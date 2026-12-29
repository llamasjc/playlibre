//! Finding a way for a character to walk from one place to another,
//! around walls and up steps, jumping where it has to.
//!
//! The ground is searched on a grid of one-stud cells. A cell can be stood
//! on when there is ground under it and room above it for the agent. From
//! a cell the agent can step to any of its eight neighbours whose ground is
//! at most a step up (or a jump up, if it can jump), or any distance down
//! (up to [`MAX_DROP`]). Several floors work: each cell's ground is found
//! from the height of the cell it was reached from.
//!
//! Other characters aren't in the navmesh, since they move: each search
//! keeps clear of where they are now when there's a way round them.
//!
//! Where each step lands is kept in a navmesh of tiles, one per area, for
//! later searches. A tile is dropped when a part or terrain in it changes,
//! and baked again when next walked over.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use foldhash::{HashMap, HashMapExt};

use crate::geometry::{Region, ray_part};
use crate::voxels::Voxels;
use crate::{ClassKind, InstanceId, InstanceTree, Property, Rotation, Vec3};

/// The size of a grid cell, in studs.
pub const CELL: f32 = 1.0;
/// The furthest an agent will drop off a ledge.
pub const MAX_DROP: f32 = 20.0;
/// How many cells the search looks at before giving up.
const MAX_VISITS: usize = 40_000;
/// How far past the start and the goal the search may wander, in cells.
const MARGIN: i32 = 40;
const FARTHEST: f32 = 1.0e8;
/// A tile's width, in cells.
const TILE: i32 = 16;
/// A tile's height, in studs.
const BAND: f32 = 256.0;
/// How far above and below its band a tile looks.
const BAND_MARGIN: f32 = 128.0;
/// The most tiles kept for one agent.
const MOST_TILES: usize = 4096;
/// The most steps remembered for one agent.
const MOST_STEPS: usize = 1 << 20;
/// The most agent shapes kept.
const MOST_AGENTS: usize = 16;
const STRAIGHT: u32 = 1000;
const DIAGONAL: u32 = 1414;
const CLIMB: u32 = 250;
const JUMP: u32 = 2000;
/// The extra cost of a cell beside another character.
const CROWD: u32 = 10_000;
const SAMPLE: f32 = 0.5;

/// What is walking: how wide and tall it is, and how high it can get up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Agent {
    /// Half its width: it needs this much room on every side.
    pub radius: f32,
    pub height: f32,
    /// The highest it can walk up without jumping.
    pub step: f32,
    /// The highest it can jump up, or 0 if it can't.
    pub jump: f32,
    pub spacing: f32,
}

impl Default for Agent {
    /// A character's size: two studs wide, five tall, stepping 0.6 and
    /// jumping about 4.5 studs up.
    fn default() -> Self {
        Self { radius: 1.0, height: 5.0, step: 0.6, jump: 4.5, spacing: f32::INFINITY }
    }
}

/// A point on a path: where, and whether to jump to get there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Waypoint {
    pub position: Vec3,
    pub jump: bool,
}

/// The solid things the search has to walk on and around in one tile.
struct World {
    parts: Vec<(InstanceId, Region, Vec3, Vec3)>,
    /// Which parts are over each 8 by 8 stud patch of ground.
    buckets: HashMap<(i32, i32), Vec<usize>>,
    /// Parts too big to bucket (a map-sized floor), checked everywhere.
    huge: Vec<usize>,
}

const BUCKET: f32 = 8.0;

/// Finds the parts that might be in a box.
pub(crate) type Near<'a> = &'a dyn Fn(Vec3, Vec3) -> Vec<InstanceId>;

fn bucket_of(x: f32, z: f32) -> (i32, i32) {
    ((x / BUCKET).floor() as i32, (z / BUCKET).floor() as i32)
}

impl World {
    /// The world's parts that might be in the box from `lo` to `hi`.
    fn new(tree: &InstanceTree, near: Near, lo: Vec3, hi: Vec3, keep: &dyn Fn(InstanceId) -> bool) -> Self {
        let mut parts = Vec::new();
        let mut buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        let mut huge = Vec::new();
        for part in near(lo, hi) {
            if !tree.class(part).is_ok_and(|c| c.is_a(ClassKind::Part))
                || tree.get_bool(part, Property::CanCollide) == Some(false)
                || !keep(part)
            {
                continue;
            }
            let Some(region) = Region::of_part(tree, part) else { continue };
            let (low, high) = region.bounds();
            if !overlaps((low, high), (lo, hi)) {
                continue;
            }
            let index = parts.len();
            parts.push((part, region, low, high));
            let (x0, z0) = bucket_of(low.x.max(lo.x), low.z.max(lo.z));
            let (x1, z1) = bucket_of(high.x.min(hi.x), high.z.min(hi.z));
            // A part over more than a few thousand patches (a map-sized
            // floor) is checked everywhere instead.
            let patches =
                (i64::from(x1) - i64::from(x0) + 1).saturating_mul(i64::from(z1) - i64::from(z0) + 1);
            if patches > 4096 {
                huge.push(index);
                continue;
            }
            for bx in x0..=x1 {
                for bz in z0..=z1 {
                    buckets.entry((bx, bz)).or_default().push(index);
                }
            }
        }
        Self { parts, buckets, huge }
    }

    fn near(&self, x: f32, z: f32) -> impl Iterator<Item = &usize> {
        self.buckets.get(&bucket_of(x, z)).map_or(&[][..], Vec::as_slice).iter().chain(&self.huge)
    }

    /// The height of the highest ground at (x, z) at or below `from`, no
    /// more than `depth` below it.
    fn ground(&self, ground: &Ground, x: f32, z: f32, from: f32, depth: f32) -> Option<f32> {
        let origin = Vec3::new(x, from, z);
        let down = Vec3::new(0.0, -1.0, 0.0);
        let mut best = depth;
        for &i in self.near(x, z) {
            let (part, _, low, high) = self.parts[i];
            if low.y > from || x < low.x || x > high.x || z < low.z || z > high.z {
                continue;
            }
            if let Some((t, normal)) = ray_part(ground.tree, part, origin, down)
                && t <= best
                && normal.y > 0.5
            {
                best = t;
            }
        }
        if let Some(voxels) = ground.terrain
            && let Some((t, normal, _)) = voxels.raycast(origin, down, best)
            && normal.y > 0.5
        {
            best = best.min(t);
        }
        (best < depth).then_some(from - best)
    }

    /// Whether an agent standing at (x, ground, z) has room.
    fn room(&self, ground: &Ground, x: f32, y: f32, z: f32, agent: &Agent) -> bool {
        let tall = (agent.height - agent.step).max(0.5);
        let center = Vec3::new(x, y + agent.step + 0.05 + tall / 2.0, z);
        let half = Vec3::new(agent.radius - 0.05, tall / 2.0, agent.radius - 0.05);
        let space = Region::Box { center, rot: Rotation::IDENTITY, half };
        let (low, high) = space.bounds();
        // The patches under its corners (often all the same one).
        let mut patches = [(0, 0); 4];
        let mut count = 0;
        for corner_x in [low.x, high.x] {
            for corner_z in [low.z, high.z] {
                let patch = bucket_of(corner_x, corner_z);
                if !patches[..count].contains(&patch) {
                    patches[count] = patch;
                    count += 1;
                }
            }
        }
        let lists = patches[..count]
            .iter()
            .map(|p| self.buckets.get(p).map_or(&[][..], Vec::as_slice))
            .chain(std::iter::once(self.huge.as_slice()));
        // (A part over several of the patches is looked at more than once,
        // which is cheaper than keeping track.)
        for list in lists {
            for &i in list {
                let (_, region, plow, phigh) = self.parts[i];
                if overlaps((plow, phigh), (low, high)) && region.overlaps(space) {
                    return false;
                }
            }
        }
        if let Some(voxels) = ground.terrain {
            let (x0, y0, z0) = crate::voxels::cell_at(low);
            let (x1, y1, z1) = crate::voxels::cell_at(high);
            for cx in x0..=x1 {
                for cy in y0..=y1 {
                    for cz in z0..=z1 {
                        if voxels.get(cx, cy, cz).is_some() {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }
}

fn overlaps(a: (Vec3, Vec3), b: (Vec3, Vec3)) -> bool {
    !(a.0.x > b.1.x || a.1.x < b.0.x || a.0.y > b.1.y || a.1.y < b.0.y || a.0.z > b.1.z || a.1.z < b.0.z)
}

/// What the rays look at besides a tile's parts.
struct Ground<'a> {
    tree: &'a InstanceTree,
    terrain: Option<&'a Voxels>,
}

impl<'a> Ground<'a> {
    fn of(tree: &'a InstanceTree, keep: &dyn Fn(InstanceId) -> bool) -> Self {
        let terrain =
            tree.terrain().filter(|t| keep(*t)).and_then(|t| tree.voxels(t).ok()).filter(|v| !v.is_empty());
        Self { tree, terrain }
    }
}

/// A cell and the height of the ground in it (in quarter studs, so floors
/// at different heights over the same cell are different places).
type Node = (i32, i32, i32);

/// Where a step from a node to a neighbour lands, and whether it's a jump.
type Landing = Option<(Node, bool)>;

type TileKey = (i32, i32, i32);

/// The other characters a search keeps clear of: their boxes, widened by
/// the agent's radius and half a cell.
struct Crowd {
    boxes: Vec<(Vec3, Vec3)>,
    height: f32,
}

impl Crowd {
    /// `characters` but the ones at the start (the agent's own) and the
    /// goal (whoever it's walking to).
    fn new(characters: &[(Vec3, Vec3)], start: Vec3, goal: Vec3, agent: &Agent) -> Self {
        let r = Vec3::new(agent.radius + 0.5 * CELL, 0.0, agent.radius + 0.5 * CELL);
        let holds = |(lo, hi): (Vec3, Vec3), p: Vec3| {
            p.x >= lo.x
                && p.x <= hi.x
                && p.z >= lo.z
                && p.z <= hi.z
                && p.y >= lo.y - agent.height
                && p.y <= hi.y
        };
        let boxes = characters
            .iter()
            .map(|&(lo, hi)| (lo - r, hi + r))
            .filter(|&b| !holds(b, start) && !holds(b, goal))
            .collect();
        Self { boxes, height: agent.height }
    }

    fn at(&self, x: f32, y: f32, z: f32) -> bool {
        self.boxes.iter().any(|(lo, hi)| {
            x > lo.x && x < hi.x && z > lo.z && z < hi.z && hi.y > y && lo.y < y + self.height
        })
    }
}

fn tile_of(cx: i32, cz: i32, y: f32) -> TileKey {
    (cx.div_euclid(TILE), cz.div_euclid(TILE), (y / BAND).floor() as i32)
}

/// One area of the navmesh: its parts, and the steps worked out in it.
struct Tile {
    lo: Vec3,
    hi: Vec3,
    world: World,
    /// The height each step lands at, and whether it's a jump.
    steps: HashMap<u64, Option<(i32, bool)>>,
    /// The search that last came through.
    used: u64,
}

/// A step's key within its tile.
fn step_key(node: Node, dx: i32, dz: i32) -> u64 {
    let (x, z) = (node.0.rem_euclid(TILE) as u64, node.1.rem_euclid(TILE) as u64);
    let (dx, dz) = ((dx + 3) as u64, (dz + 3) as u64);
    u64::from(node.2 as u32) | x << 32 | z << 36 | dx << 40 | dz << 43
}

impl Tile {
    fn bake(
        tree: &InstanceTree,
        near: Near,
        key: TileKey,
        agent: &Agent,
        keep: &dyn Fn(InstanceId) -> bool,
    ) -> Self {
        let edge = agent.radius + 4.0 * CELL;
        let span = TILE as f32 * CELL;
        let lo = Vec3::new(
            key.0 as f32 * span - edge,
            key.2 as f32 * BAND - BAND_MARGIN,
            key.1 as f32 * span - edge,
        );
        let hi = Vec3::new(
            (key.0 + 1) as f32 * span + edge,
            (key.2 + 1) as f32 * BAND + BAND_MARGIN,
            (key.1 + 1) as f32 * span + edge,
        );
        Self { lo, hi, world: World::new(tree, near, lo, hi, keep), steps: HashMap::new(), used: 0 }
    }

    fn step(&mut self, ground: &Ground, agent: &Agent, node: Node, dx: i32, dz: i32) -> Landing {
        let key = step_key(node, dx, dz);
        if let Some(landing) = self.steps.get(&key) {
            return landing.map(|(level, jump)| ((node.0 + dx, node.1 + dz, level), jump));
        }
        let landing = self.work_out(ground, agent, node, dx, dz);
        self.steps.insert(key, landing.map(|(to, jump)| (to.2, jump)));
        landing
    }

    fn work_out(&self, ground: &Ground, agent: &Agent, node: Node, dx: i32, dz: i32) -> Landing {
        let world = &self.world;
        let height = node.2 as f32 / 4.0;
        let (nx, nz) = (node.0 + dx, node.1 + dz);
        let (x, z) = (middle(nx), middle(nz));
        let top = height + agent.step.max(agent.jump) + 0.05;
        let floor = world.ground(ground, x, z, top, top - height + MAX_DROP)?;
        let rise = floor - height;
        let jump = rise > agent.step + 0.01;
        if jump && rise > agent.jump {
            return None;
        }
        if !world.room(ground, x, floor, z, agent) {
            return None;
        }
        let leap = dx.abs().max(dz.abs());
        if leap > 1 && !jump {
            // Leaps are only for getting up onto ledges.
            return None;
        }
        // A jump needs room to get up there, all the way from here.
        if jump {
            let (ux, uz) = (dx.signum(), dz.signum());
            for i in 0..leap {
                let (cx, cz) = (middle(node.0 + ux * i), middle(node.1 + uz * i));
                if !world.room(ground, cx, floor, cz, agent) {
                    return None;
                }
            }
        }
        Some(((nx, nz, level(floor)), jump))
    }
}

/// The navmesh for one agent shape.
#[derive(Default)]
struct Mesh {
    tiles: HashMap<TileKey, Tile>,
    /// The parts in its tiles, and where they were when baked.
    baked: HashMap<InstanceId, (Vec3, Vec3)>,
    searches: u64,
}

impl Mesh {
    /// Drops the tiles gone longest without a search until at most half of
    /// `most` steps are left, if there are more than `most`.
    fn trim(&mut self, most: usize) {
        let mut left: usize = self.tiles.values().map(|t| t.steps.len()).sum();
        if left <= most {
            return;
        }
        let mut tiles: Vec<_> = self.tiles.iter().map(|(key, t)| (t.used, *key, t.steps.len())).collect();
        tiles.sort_unstable();
        for (_, key, steps) in tiles {
            if left <= most / 2 {
                break;
            }
            self.tiles.remove(&key);
            left -= steps;
        }
        let kept: std::collections::HashSet<InstanceId> =
            self.tiles.values().flat_map(|t| t.world.parts.iter().map(|p| p.0)).collect();
        self.baked.retain(|id, _| kept.contains(id));
    }

    fn tile(
        &mut self,
        tree: &InstanceTree,
        near: Near,
        key: TileKey,
        agent: &Agent,
        keep: &dyn Fn(InstanceId) -> bool,
    ) -> &mut Tile {
        if !self.tiles.contains_key(&key) {
            if self.tiles.len() >= MOST_TILES {
                self.tiles.clear();
                self.baked.clear();
            }
            let tile = Tile::bake(tree, near, key, agent, keep);
            for &(id, _, low, high) in &tile.world.parts {
                self.baked.insert(id, (low, high));
            }
            self.tiles.insert(key, tile);
        }
        let tile = self.tiles.get_mut(&key).expect("the tile was just baked");
        tile.used = self.searches;
        tile
    }

    #[allow(clippy::too_many_arguments)]
    fn tile_round(
        &mut self,
        tree: &InstanceTree,
        near: Near,
        last: &mut TileKey,
        x: f32,
        y: f32,
        z: f32,
        agent: &Agent,
        keep: &dyn Fn(InstanceId) -> bool,
    ) -> &World {
        let side = agent.radius + 0.1;
        let covers = |t: &Tile| {
            x - side >= t.lo.x
                && x + side <= t.hi.x
                && z - side >= t.lo.z
                && z + side <= t.hi.z
                && y - MAX_DROP >= t.lo.y
                && y + agent.height + agent.jump <= t.hi.y
        };
        if !self.tiles.get(last).is_some_and(covers) {
            *last = tile_of(cell(x), cell(z), y);
        }
        &self.tile(tree, near, *last, agent, keep).world
    }

    fn forget(&mut self, area: (Vec3, Vec3)) {
        self.tiles.retain(|_, tile| !overlaps((tile.lo, tile.hi), area));
    }

    #[allow(clippy::too_many_arguments)]
    fn search(
        &mut self,
        tree: &InstanceTree,
        near: Near,
        start: Vec3,
        goal: Vec3,
        agent: Agent,
        keep: &dyn Fn(InstanceId) -> bool,
        characters: &[(Vec3, Vec3)],
    ) -> Option<Vec<Waypoint>> {
        if ![start.x, start.y, start.z, goal.x, goal.y, goal.z].iter().all(|v| v.abs() < FARTHEST) {
            return None;
        }
        self.trim(MOST_STEPS);
        self.searches += 1;
        let ground = Ground::of(tree, keep);
        let (sx, sz, gx, gz) = (cell(start.x), cell(start.z), cell(goal.x), cell(goal.z));
        let (min_x, max_x) = (sx.min(gx) - MARGIN, sx.max(gx) + MARGIN);
        let (min_z, max_z) = (sz.min(gz) - MARGIN, sz.max(gz) + MARGIN);
        let reach = agent.height + MAX_DROP;
        let start_ground = self.tile(tree, near, tile_of(sx, sz, start.y), &agent, keep).world.ground(
            &ground,
            start.x,
            start.z,
            start.y + agent.step,
            reach,
        )?;
        let goal_tile = self.tile(tree, near, tile_of(gx, gz, goal.y), &agent, keep);
        let goal_ground = goal_tile.world.ground(&ground, goal.x, goal.z, goal.y + agent.step, reach)?;
        // Nowhere to stand at the goal: no need to look everywhere first.
        if !goal_tile.world.room(&ground, middle(gx), goal_ground, middle(gz), &agent) {
            return None;
        }

        let crowd = Crowd::new(characters, start, goal, &agent);
        let first: Node = (sx, sz, level(start_ground));
        let goal_level = level(goal_ground);
        let guess = |n: Node| {
            let (dx, dz) = ((n.0 - gx).unsigned_abs(), (n.1 - gz).unsigned_abs());
            dx.max(dz) * STRAIGHT
                + dx.min(dz) * (DIAGONAL - STRAIGHT)
                + (goal_level - n.2).max(0) as u32 * CLIMB
        };
        let mut open = BinaryHeap::new();
        let mut cost: HashMap<Node, u32> = HashMap::new();
        let mut came: HashMap<Node, (Node, bool)> = HashMap::new();
        cost.insert(first, 0);
        open.push(Open { guess: guess(first), cost: 0, node: first });
        let mut visits = 0;
        let mut end = None;
        while let Some(Open { node, cost: here, .. }) = open.pop() {
            if cost.get(&node).is_some_and(|c| *c < here) {
                continue;
            }
            if node.0 == gx && node.1 == gz && (node.2 as f32 / 4.0 - goal_ground).abs() <= agent.step + 0.3 {
                end = Some(node);
                break;
            }
            visits += 1;
            if visits > MAX_VISITS {
                return None;
            }
            let tile = self.tile(tree, near, tile_of(node.0, node.1, node.2 as f32 / 4.0), &agent, keep);
            let mut step_to = |dx: i32, dz: i32| -> Landing {
                let (nx, nz) = (node.0 + dx, node.1 + dz);
                if nx < min_x || nx > max_x || nz < min_z || nz > max_z {
                    return None;
                }
                tile.step(&ground, &agent, node, dx, dz)
            };
            let sides = [step_to(1, 0), step_to(-1, 0), step_to(0, 1), step_to(0, -1)];
            let side = |dx: i32, dz: i32| match (dx, dz) {
                (1, 0) => sides[0],
                (-1, 0) => sides[1],
                (0, 1) => sides[2],
                _ => sides[3],
            };
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
                let diagonal = dx != 0 && dz != 0;
                // No cutting corners: a diagonal needs both sides clear.
                if diagonal && (side(dx, 0).is_none() || side(0, dz).is_none()) {
                    continue;
                }
                // Next to a ledge there's no room to stand right under its
                // edge, so a jump up it can start a cell or two back.
                let mut found = if diagonal { step_to(dx, dz) } else { side(dx, dz) };
                let mut leap: u32 = 1;
                if found.is_none() && !diagonal {
                    for k in 2..=3 {
                        found = step_to(dx * k, dz * k);
                        if found.is_some() {
                            leap = k as u32;
                            break;
                        }
                    }
                }
                let Some((next, jump)) = found else { continue };
                let length = if diagonal { DIAGONAL } else { leap * STRAIGHT };
                let climb = (next.2 - node.2).max(0) as u32 * CLIMB;
                let crowded = crowd.at(middle(next.0), next.2 as f32 / 4.0, middle(next.1));
                let total =
                    here + length + climb + if jump { JUMP } else { 0 } + if crowded { CROWD } else { 0 };
                if cost.get(&next).is_none_or(|c| total < *c) {
                    cost.insert(next, total);
                    came.insert(next, (node, jump));
                    open.push(Open { guess: total + guess(next), cost: total, node: next });
                }
            }
        }
        let end = end?;
        // Walk back from the goal, then keep only the corners and the jumps.
        let mut nodes = vec![(end, false)];
        let mut at = end;
        while let Some(&(before, jump)) = came.get(&at) {
            nodes.last_mut().expect("there is a node").1 = jump;
            nodes.push((before, false));
            at = before;
        }
        nodes.reverse();
        let point = |n: Node| Vec3::new(middle(n.0), n.2 as f32 / 4.0, middle(n.1));
        let mut corners = vec![Waypoint { position: Vec3::new(start.x, start_ground, start.z), jump: false }];
        for i in 1..nodes.len() {
            let (node, jump) = nodes[i];
            let last = i + 1 == nodes.len();
            let turns = !last && {
                let (a, b, c) = (nodes[i - 1].0, node, nodes[i + 1].0);
                (b.0 - a.0, b.1 - a.1) != (c.0 - b.0, c.1 - b.1) || nodes[i + 1].1 || (c.2 != b.2)
            };
            if last {
                corners.push(Waypoint { position: Vec3::new(goal.x, goal_ground, goal.z), jump });
            } else if jump || turns {
                corners.push(Waypoint { position: point(node), jump });
            }
        }
        let corners = self.straighten(tree, near, &ground, &agent, keep, &crowd, &corners);
        Some(self.spread(tree, near, &ground, &agent, keep, &corners))
    }

    #[allow(clippy::too_many_arguments)]
    fn straighten(
        &mut self,
        tree: &InstanceTree,
        near: Near,
        ground: &Ground,
        agent: &Agent,
        keep: &dyn Fn(InstanceId) -> bool,
        crowd: &Crowd,
        corners: &[Waypoint],
    ) -> Vec<Waypoint> {
        let mut out = vec![corners[0]];
        let mut from = 0;
        let mut i = 1;
        while i < corners.len() {
            let mut to = i;
            if !corners[i].jump {
                for j in i + 1..corners.len() {
                    if corners[j].jump
                        || !self.walkable(
                            tree,
                            near,
                            ground,
                            agent,
                            keep,
                            crowd,
                            corners[from].position,
                            corners[j].position,
                        )
                    {
                        break;
                    }
                    to = j;
                }
            }
            out.push(corners[to]);
            from = to;
            i = to + 1;
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn walkable(
        &mut self,
        tree: &InstanceTree,
        near: Near,
        ground: &Ground,
        agent: &Agent,
        keep: &dyn Fn(InstanceId) -> bool,
        crowd: &Crowd,
        from: Vec3,
        to: Vec3,
    ) -> bool {
        let (dx, dz) = (to.x - from.x, to.z - from.z);
        let through = crowd.at(from.x, from.y, from.z) || crowd.at(to.x, to.y, to.z);
        let samples = ((dx * dx + dz * dz).sqrt() / SAMPLE).ceil().max(1.0) as usize;
        let mut y = from.y;
        let mut last = tile_of(cell(from.x), cell(from.z), y);
        for i in 1..=samples {
            let t = i as f32 / samples as f32;
            let (x, z) = (from.x + dx * t, from.z + dz * t);
            let world = self.tile_round(tree, near, &mut last, x, y, z, agent, keep);
            let Some(floor) = world.ground(ground, x, z, y + agent.step + 0.05, 2.0 * agent.step + 0.1)
            else {
                return false;
            };
            if !world.room(ground, x, floor, z, agent) || (!through && crowd.at(x, floor, z)) {
                return false;
            }
            y = floor;
        }
        (y - to.y).abs() <= agent.step + 0.05
    }

    fn spread(
        &mut self,
        tree: &InstanceTree,
        near: Near,
        ground: &Ground,
        agent: &Agent,
        keep: &dyn Fn(InstanceId) -> bool,
        corners: &[Waypoint],
    ) -> Vec<Waypoint> {
        if !(agent.spacing > 0.0 && agent.spacing.is_finite()) {
            return corners.to_vec();
        }
        let mut out = vec![corners[0]];
        for pair in corners.windows(2) {
            let (a, b) = (pair[0].position, pair[1].position);
            let (dx, dz) = (b.x - a.x, b.z - a.z);
            let parts = ((dx * dx + dz * dz).sqrt() / agent.spacing).ceil() as usize;
            if !pair[1].jump && parts > 1 {
                let mut y = a.y;
                let mut last = tile_of(cell(a.x), cell(a.z), y);
                for i in 1..parts {
                    let t = i as f32 / parts as f32;
                    let (x, z) = (a.x + dx * t, a.z + dz * t);
                    let world = self.tile_round(tree, near, &mut last, x, y, z, agent, keep);
                    y = world
                        .ground(ground, x, z, y + agent.step + 0.05, 2.0 * agent.step + 0.1)
                        .unwrap_or(a.y + (b.y - a.y) * t);
                    out.push(Waypoint { position: Vec3::new(x, y, z), jump: false });
                }
            }
            out.push(pair[1]);
        }
        out
    }
}

#[derive(PartialEq)]
struct Open {
    guess: u32,
    /// The cost so far: of equal guesses, the one furthest along goes first
    /// (on open ground that heads straight for the goal).
    cost: u32,
    node: Node,
}

impl Eq for Open {}

impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        other.guess.cmp(&self.guess).then(self.cost.cmp(&other.cost))
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn cell(v: f32) -> i32 {
    (v / CELL).floor() as i32
}

fn middle(c: i32) -> f32 {
    (c as f32 + 0.5) * CELL
}

fn level(y: f32) -> i32 {
    (y * 4.0).round() as i32
}

/// Finds a way from `start` to `goal` (each a point at or a little above
/// the ground, like a character's middle) for `agent`, among the parts
/// `keep` accepts. Returns the waypoints from the start to the goal, each
/// on the ground, or `None` if there is no way.
pub fn find_path(
    tree: &InstanceTree,
    start: Vec3,
    goal: Vec3,
    agent: Agent,
    keep: impl Fn(InstanceId) -> bool,
) -> Option<Vec<Waypoint>> {
    Mesh::default().search(tree, &|lo, hi| tree.parts_near_box(lo, hi), start, goal, agent, &keep, &[])
}

fn agent_key(agent: &Agent) -> [u32; 4] {
    [agent.radius.to_bits(), agent.height.to_bits(), agent.step.to_bits(), agent.jump.to_bits()]
}

/// Whether `id` is part of a character (a model with a humanoid), which
/// paths don't go round.
fn in_character(tree: &InstanceTree, id: InstanceId) -> bool {
    let workspace = tree.workspace();
    let mut at = Some(id);
    while let Some(here) = at {
        if here == workspace {
            return false;
        }
        if tree.find_first_child_of_class(here, ClassKind::Humanoid).ok().flatten().is_some() {
            return true;
        }
        at = tree.parent(here).ok().flatten();
    }
    false
}

/// Where a part is for paths to go round, if they go round it.
fn obstacle(tree: &InstanceTree, id: InstanceId) -> Option<(Vec3, Vec3)> {
    if !tree.exists(id)
        || tree.is_destroyed(id).unwrap_or(true)
        || !tree.class(id).is_ok_and(|c| c.is_a(ClassKind::Part))
        || tree.get_bool(id, Property::CanCollide) == Some(false)
        || !tree.is_descendant_of(id, tree.workspace()).unwrap_or(false)
        || in_character(tree, id)
    {
        return None;
    }
    Region::of_part(tree, id).map(Region::bounds)
}

/// A world's navmeshes, one for each agent shape asked about, kept up to
/// date with the world.
#[derive(Default)]
pub struct NavMeshes {
    meshes: HashMap<[u32; 4], Mesh>,
    moved_read: usize,
    moved_epoch: u64,
    touched_read: usize,
    touched_epoch: u64,
    terrain: Option<(InstanceId, u64)>,
    prints: HashMap<(i32, i32, i32), u64>,
    /// Each humanoid and the model it was last seen in.
    characters: HashMap<InstanceId, InstanceId>,
}

impl Clone for NavMeshes {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for NavMeshes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NavMeshes").field("agents", &self.meshes.len()).finish()
    }
}

impl NavMeshes {
    /// [`find_path`] among everything but characters, on the navmesh,
    /// keeping clear of characters where it can.
    pub(crate) fn find_path(
        &mut self,
        tree: &InstanceTree,
        near: Near,
        start: Vec3,
        goal: Vec3,
        agent: Agent,
    ) -> Option<Vec<Waypoint>> {
        self.refresh(tree);
        if !self.meshes.contains_key(&agent_key(&agent)) && self.meshes.len() >= MOST_AGENTS {
            self.meshes.clear();
        }
        let characters = self.crowd(tree);
        let mesh = self.meshes.entry(agent_key(&agent)).or_default();
        mesh.search(tree, near, start, goal, agent, &|part| !in_character(tree, part), &characters)
    }

    /// Each character's box.
    fn crowd(&self, tree: &InstanceTree) -> Vec<(Vec3, Vec3)> {
        let mut boxes = Vec::new();
        for (&humanoid, &model) in &self.characters {
            if tree.is_destroyed(humanoid).unwrap_or(true)
                || tree.parent(humanoid).ok().flatten() != Some(model)
                || !tree.is_descendant_of(model, tree.workspace()).unwrap_or(false)
            {
                continue;
            }
            let parts = tree.descendants(model).unwrap_or_default();
            let bounds = parts
                .into_iter()
                .filter(|&id| tree.class(id).is_ok_and(|c| c.is_a(ClassKind::Part)))
                .filter_map(|id| Region::of_part(tree, id).map(Region::bounds))
                .reduce(|a, b| {
                    (
                        Vec3::new(a.0.x.min(b.0.x), a.0.y.min(b.0.y), a.0.z.min(b.0.z)),
                        Vec3::new(a.1.x.max(b.1.x), a.1.y.max(b.1.y), a.1.z.max(b.1.z)),
                    )
                });
            boxes.extend(bounds);
        }
        boxes
    }

    /// How many tiles are baked, over every agent shape.
    pub fn tiles(&self) -> usize {
        self.meshes.values().map(|m| m.tiles.len()).sum()
    }

    fn forget(&mut self, area: (Vec3, Vec3)) {
        for mesh in self.meshes.values_mut() {
            mesh.forget(area);
        }
    }

    fn start_over(&mut self, tree: &InstanceTree) {
        self.meshes.clear();
        self.moved_read = tree.moved_len();
        self.moved_epoch = tree.moved_epoch();
        self.touched_read = tree.touched_len();
        self.touched_epoch = tree.touched_epoch();
        self.terrain = None;
        self.prints.clear();
        self.characters.clear();
        for humanoid in tree.descendants_of_class(tree.workspace(), ClassKind::Humanoid) {
            if let Ok(Some(model)) = tree.parent(humanoid) {
                self.characters.insert(humanoid, model);
            }
        }
    }

    fn refresh(&mut self, tree: &InstanceTree) {
        let (moved_epoch, moved) = tree.moved_since(self.moved_read);
        let (touched_epoch, touched) = tree.touched_since(self.touched_read);
        if self.meshes.is_empty() || moved_epoch != self.moved_epoch || touched_epoch != self.touched_epoch {
            self.start_over(tree);
        } else {
            let mut ids: Vec<InstanceId> = Vec::new();
            let mut seen = foldhash::HashSet::default();
            for &id in moved {
                if !seen.insert(id) {
                    continue;
                }
                ids.push(id);
                let model = tree.class(id).is_ok_and(|c| !c.is_a(ClassKind::Part))
                    || !tree.children(id).is_ok_and(|c| c.is_empty());
                let mut below = Vec::new();
                if tree.class(id).is_ok_and(|c| c == ClassKind::Humanoid) {
                    below.extend(self.characters.remove(&id));
                    if let Ok(Some(model)) = tree.parent(id)
                        && tree.is_descendant_of(model, tree.workspace()).unwrap_or(false)
                    {
                        self.characters.insert(id, model);
                        below.push(model);
                    }
                } else if model {
                    below.push(id);
                }
                for root in below {
                    for d in tree.descendants(root).unwrap_or_default() {
                        if seen.insert(d) {
                            ids.push(d);
                        }
                    }
                }
            }
            let moved_count = ids.len();
            for &id in &ids {
                if tree.class(id).is_ok_and(|c| c == ClassKind::Humanoid) {
                    match tree.parent(id) {
                        Ok(Some(model))
                            if tree.is_descendant_of(model, tree.workspace()).unwrap_or(false) =>
                        {
                            self.characters.insert(id, model);
                        }
                        _ => {
                            self.characters.remove(&id);
                        }
                    }
                }
            }
            for &id in touched {
                if seen.insert(id) {
                    ids.push(id);
                }
            }
            // Where baked tiles are: a change anywhere else forgets nothing,
            // so it is passed over without the full look at the part (with
            // a world being built, tens of thousands of new parts a plan,
            // that look took up to a quarter of a second).
            let spans: Vec<(Vec3, Vec3)> =
                self.meshes.values().flat_map(|m| m.tiles.values().map(|t| (t.lo, t.hi))).collect();
            let all = spans.iter().copied().reduce(|a, b| {
                (
                    Vec3::new(a.0.x.min(b.0.x), a.0.y.min(b.0.y), a.0.z.min(b.0.z)),
                    Vec3::new(a.1.x.max(b.1.x), a.1.y.max(b.1.y), a.1.z.max(b.1.z)),
                )
            });
            let near_tiles = |b: (Vec3, Vec3)| {
                all.is_some_and(|all| overlaps(all, b)) && spans.iter().any(|t| overlaps(*t, b))
            };
            for (i, id) in ids.into_iter().enumerate() {
                if !self.meshes.values().any(|m| m.baked.contains_key(&id))
                    && !Region::of_part(tree, id).map(Region::bounds).is_some_and(near_tiles)
                {
                    continue;
                }
                let now = obstacle(tree, id);
                let mut areas = Vec::new();
                for mesh in self.meshes.values_mut() {
                    let was = mesh.baked.get(&id).copied();
                    if i >= moved_count && was.is_some() == now.is_some() {
                        continue;
                    }
                    if was != now {
                        areas.extend(was);
                        areas.extend(now);
                        mesh.baked.remove(&id);
                    }
                }
                for area in areas {
                    self.forget(area);
                }
            }
        }
        self.moved_read = tree.moved_len();
        self.touched_read = tree.touched_len();
        self.refresh_terrain(tree);
    }

    fn refresh_terrain(&mut self, tree: &InstanceTree) {
        let voxels = tree.terrain().and_then(|t| tree.voxels(t).ok().map(|v| (t, v)));
        let now = voxels.map(|(t, v)| (t, v.version()));
        if now == self.terrain {
            return;
        }
        self.terrain = now;
        let mut prints = HashMap::new();
        if let Some((_, voxels)) = voxels {
            for chunk in voxels.chunks() {
                prints.insert(chunk, voxels.chunk_fingerprint(chunk));
            }
        }
        let mut changed: Vec<(i32, i32, i32)> = Vec::new();
        for (chunk, print) in &prints {
            if self.prints.get(chunk) != Some(print) {
                changed.push(*chunk);
            }
        }
        for chunk in self.prints.keys() {
            if !prints.contains_key(chunk) {
                changed.push(*chunk);
            }
        }
        self.prints = prints;
        let side = crate::voxels::CHUNK_STUDS;
        for (cx, cy, cz) in changed {
            let lo = Vec3::new(cx as f32 * side, cy as f32 * side, cz as f32 * side);
            self.forget((lo, lo + Vec3::new(side, side, side)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PropertyValue;

    fn block(tree: &mut InstanceTree, pos: [f32; 3], size: [f32; 3]) -> InstanceId {
        let id = tree.create(ClassKind::Part, "Block").unwrap();
        tree.set_parent(id, Some(tree.workspace())).unwrap();
        tree.set(id, Property::Position, PropertyValue::Vec3(Vec3::new(pos[0], pos[1], pos[2]))).unwrap();
        tree.set(id, Property::Size, PropertyValue::Vec3(Vec3::new(size[0], size[1], size[2]))).unwrap();
        id
    }

    fn floor() -> InstanceTree {
        let mut tree = InstanceTree::new();
        block(&mut tree, [0.0, -0.5, 0.0], [100.0, 1.0, 100.0]);
        tree
    }

    fn path(tree: &InstanceTree, from: [f32; 3], to: [f32; 3]) -> Option<Vec<Waypoint>> {
        let v = |p: [f32; 3]| Vec3::new(p[0], p[1], p[2]);
        find_path(tree, v(from), v(to), Agent::default(), |_| true)
    }

    #[test]
    fn walks_straight_across_open_ground() {
        let tree = floor();
        let way = path(&tree, [0.0, 2.0, 0.0], [20.0, 2.0, 0.0]).unwrap();
        assert_eq!(way.len(), 2, "{way:?}");
        assert_eq!(way[1].position, Vec3::new(20.0, 0.0, 0.0));
        assert!(way.iter().all(|w| !w.jump));
    }

    #[test]
    fn a_part_of_any_size_can_be_walked_past() {
        let mut tree = floor();
        block(&mut tree, [0.0, -5.0, 0.0], [1.0e30, 1.0, 1.0e30]);
        assert!(path(&tree, [0.0, 2.0, 0.0], [20.0, 2.0, 0.0]).is_some());
    }

    #[test]
    fn walks_straight_at_any_angle() {
        let tree = floor();
        let way = path(&tree, [-30.0, 2.0, -20.0], [35.0, 2.0, 7.0]).unwrap();
        assert_eq!(way.len(), 2, "{way:?}");
    }

    #[test]
    fn spacing_adds_waypoints_along_the_way() {
        let tree = floor();
        let agent = Agent { spacing: 4.0, ..Agent::default() };
        let way =
            find_path(&tree, Vec3::new(0.0, 2.0, 0.0), Vec3::new(20.0, 2.0, 0.0), agent, |_| true).unwrap();
        assert_eq!(way.len(), 6, "{way:?}");
        for pair in way.windows(2) {
            assert!((pair[1].position - pair[0].position).length() <= 4.01, "{way:?}");
            assert!(pair[1].position.y.abs() < 0.01, "{way:?}");
        }
    }

    #[test]
    fn corners_are_cut_only_where_there_is_room() {
        let mut tree = floor();
        block(&mut tree, [10.0, 5.0, -4.0], [1.0, 10.0, 30.0]);
        let way = path(&tree, [0.0, 2.0, 0.0], [20.0, 2.0, 0.0]).unwrap();
        assert_eq!(way.len(), 4, "{way:?}");
        assert!(way[1..3].iter().all(|w| w.position.z > 11.5 && w.position.z < 13.0), "{way:?}");
    }

    #[test]
    fn goes_round_a_wall() {
        let mut tree = floor();
        // A wall across the way, with a gap at its far end.
        block(&mut tree, [10.0, 5.0, -4.0], [1.0, 10.0, 30.0]);
        let way = path(&tree, [0.0, 2.0, 0.0], [20.0, 2.0, 0.0]).unwrap();
        assert!(way.len() > 2, "{way:?}");
        // It goes round the end of the wall (z beyond 11).
        assert!(way.iter().any(|w| w.position.z > 11.0), "{way:?}");
    }

    #[test]
    fn jumps_up_ledges_but_not_cliffs() {
        let mut tree = floor();
        // A 3-stud ledge: a jump up.
        block(&mut tree, [15.0, 1.5, 0.0], [10.0, 3.0, 100.0]);
        let way = path(&tree, [0.0, 2.0, 0.0], [15.0, 5.0, 0.0]).unwrap();
        assert!(way.iter().any(|w| w.jump), "{way:?}");
        assert!((way.last().unwrap().position.y - 3.0).abs() < 0.01);
        // A 10-stud cliff all the way across: no way up.
        let mut tree = floor();
        block(&mut tree, [15.0, 5.0, 0.0], [10.0, 10.0, 100.0]);
        assert!(path(&tree, [0.0, 2.0, 0.0], [15.0, 12.0, 0.0]).is_none());
    }

    #[test]
    fn climbs_stairs_without_jumping() {
        let mut tree = floor();
        for i in 0..8 {
            let h = 0.5 * (i + 1) as f32;
            block(&mut tree, [5.0 + i as f32, h / 2.0, 0.0], [1.0, h, 6.0]);
        }
        block(&mut tree, [20.0, 2.0, 0.0], [14.0, 4.0, 6.0]);
        // Walls on both sides, so the stairs are the way.
        let way = path(&tree, [0.0, 2.0, 0.0], [20.0, 6.0, 0.0]).unwrap();
        assert!(!way.iter().any(|w| w.jump), "{way:?}");
        assert!((way.last().unwrap().position.y - 4.0).abs() < 0.01);
    }

    #[test]
    fn a_boxed_in_goal_has_no_path() {
        let mut tree = floor();
        for (pos, size) in [
            ([20.0, 5.0, 4.0], [10.0, 10.0, 1.0]),
            ([20.0, 5.0, -4.0], [10.0, 10.0, 1.0]),
            ([24.0, 5.0, 0.0], [1.0, 10.0, 8.0]),
            ([16.0, 5.0, 0.0], [1.0, 10.0, 8.0]),
        ] {
            block(&mut tree, pos, size);
        }
        assert!(path(&tree, [0.0, 2.0, 0.0], [20.0, 2.0, 0.0]).is_none());
    }

    #[test]
    fn the_navmesh_is_reused_and_only_changed_tiles_are_baked_again() {
        let mut tree = floor();
        let wall = block(&mut tree, [10.0, 5.0, -4.0], [1.0, 10.0, 30.0]);
        let (from, to) = (Vec3::new(0.0, 2.0, 0.0), Vec3::new(20.0, 2.0, 0.0));
        let first = tree.find_path(from, to, Agent::default()).unwrap();
        assert_eq!(Some(&first), path(&tree, [0.0, 2.0, 0.0], [20.0, 2.0, 0.0]).as_ref());
        let tiles = tree.nav_tiles();
        assert!(tiles > 1);
        assert_eq!(tree.find_path(from, to, Agent::default()).as_ref(), Some(&first));
        let mut index = crate::geometry::PartIndex::new();
        index.refresh(&tree);
        assert_eq!(tree.clone().find_path_in(&index, from, to, Agent::default()), Some(first));
        assert_eq!(tree.nav_tiles(), tiles);

        // Far off: nothing on the way changes.
        block(&mut tree, [-45.0, 0.5, -45.0], [1.0, 1.0, 1.0]);
        tree.find_path(from, to, Agent::default()).unwrap();
        assert_eq!(tree.nav_tiles(), tiles);

        // The wall goes: only the tiles round it are baked again.
        let mut nav = NavMeshes::default();
        let far = Vec3::new(-40.0, 2.0, 40.0);
        nav.find_path(&tree, &|lo, hi| tree.parts_near_box(lo, hi), from, to, Agent::default()).unwrap();
        nav.find_path(
            &tree,
            &|lo, hi| tree.parts_near_box(lo, hi),
            far,
            far + Vec3::new(2.0, 0.0, 0.0),
            Agent::default(),
        )
        .unwrap();
        let before = nav.tiles();
        tree.set(wall, Property::CanCollide, PropertyValue::Bool(false)).unwrap();
        nav.refresh(&tree);
        let after = nav.tiles();
        assert!(after > 0 && after < before, "{after} {before}");
        let straight =
            nav.find_path(&tree, &|lo, hi| tree.parts_near_box(lo, hi), from, to, Agent::default()).unwrap();
        assert_eq!(straight.len(), 2, "{straight:?}");
        let now = nav.tiles();
        tree.set(wall, Property::Size, PropertyValue::Vec3(Vec3::new(1.0, 10.0, 31.0))).unwrap();
        nav.refresh(&tree);
        assert_eq!(nav.tiles(), now);

        // It comes back somewhere else.
        tree.set(wall, Property::CanCollide, PropertyValue::Bool(true)).unwrap();
        tree.set(wall, Property::Position, PropertyValue::Vec3(Vec3::new(12.0, 5.0, -4.0))).unwrap();
        let round = tree.find_path(from, to, Agent::default()).unwrap();
        assert!(round.iter().any(|w| w.position.z > 11.0), "{round:?}");
    }

    #[test]
    fn new_parts_count_where_tiles_are_and_far_ones_cost_nothing() {
        let mut tree = floor();
        let (from, to) = (Vec3::new(0.0, 2.0, 0.0), Vec3::new(20.0, 2.0, 0.0));
        assert_eq!(tree.find_path(from, to, Agent::default()).unwrap().len(), 2);
        let tiles = tree.nav_tiles();
        // A town being built far off: no tile is baked again.
        for i in 0..2000 {
            let (x, z) = (200.0 + (i % 40) as f32 * 3.0, 200.0 + (i / 40) as f32 * 3.0);
            block(&mut tree, [x, 1.0, z], [2.0, 2.0, 2.0]);
        }
        assert_eq!(tree.find_path(from, to, Agent::default()).unwrap().len(), 2);
        assert_eq!(tree.nav_tiles(), tiles);
        // A new wall across the way is walked round.
        block(&mut tree, [10.0, 5.0, -4.0], [1.0, 10.0, 30.0]);
        let round = tree.find_path(from, to, Agent::default()).unwrap();
        assert!(round.iter().any(|w| w.position.z > 10.0), "{round:?}");
    }

    #[test]
    fn old_steps_are_let_go_and_paths_stay_the_same() {
        let mut tree = floor();
        block(&mut tree, [10.0, 5.0, -4.0], [1.0, 10.0, 30.0]);
        let near = |lo, hi| tree.parts_near_box(lo, hi);
        let mut mesh = Mesh::default();
        let find = |mesh: &mut Mesh, from: Vec3, to: Vec3| {
            mesh.search(&tree, &near, from, to, Agent::default(), &|_| true, &[]).unwrap()
        };
        let (from, to) = (Vec3::new(0.0, 2.0, 0.0), Vec3::new(20.0, 2.0, 0.0));
        let (old, new) = (Vec3::new(-40.0, 2.0, 40.0), Vec3::new(-36.0, 2.0, 40.0));
        let first = find(&mut mesh, from, to);
        assert_eq!(find(&mut mesh, from, to), first);
        let wide: usize = mesh.tiles.values().map(|t| t.steps.len()).sum();
        find(&mut mesh, old, new);
        let last = tile_of(cell(old.x), cell(old.z), 0.0);
        mesh.trim(wide);
        let left: usize = mesh.tiles.values().map(|t| t.steps.len()).sum();
        assert!(left <= wide / 2, "{left} {wide}");
        assert!(mesh.tiles.contains_key(&last));
        assert_eq!(find(&mut mesh, from, to), first);
    }

    fn character(tree: &mut InstanceTree, pos: [f32; 3], size: [f32; 3]) -> InstanceId {
        let model = tree.create(ClassKind::Model, "Npc").unwrap();
        tree.set_parent(model, Some(tree.workspace())).unwrap();
        let body = block(tree, pos, size);
        tree.set_parent(body, Some(model)).unwrap();
        let humanoid = tree.create(ClassKind::Humanoid, "Humanoid").unwrap();
        tree.set_parent(humanoid, Some(model)).unwrap();
        humanoid
    }

    #[test]
    fn characters_are_not_in_the_navmesh() {
        let mut tree = floor();
        let humanoid = character(&mut tree, [10.0, 5.0, 0.0], [1.0, 10.0, 100.0]);
        let (from, to) = (Vec3::new(0.0, 2.0, 0.0), Vec3::new(20.0, 2.0, 0.0));
        let path = tree.find_path(from, to, Agent::default()).unwrap();
        assert!(path.iter().all(|w| w.position.z.abs() < 5.0), "{path:?}");
        tree.destroy(humanoid).unwrap();
        assert!(tree.find_path(from, to, Agent::default()).is_none());
    }

    #[test]
    fn goes_round_other_characters() {
        let mut tree = floor();
        let (from, to) = (Vec3::new(0.0, 2.0, 0.0), Vec3::new(20.0, 2.0, 0.0));
        assert_eq!(tree.find_path(from, to, Agent::default()).unwrap().len(), 2);
        let humanoid = character(&mut tree, [10.0, 2.5, 0.0], [2.0, 5.0, 1.0]);
        let path = tree.find_path(from, to, Agent::default()).unwrap();
        assert!(path.len() > 2, "{path:?}");
        for pair in path.windows(2) {
            let (a, b) = (pair[0].position, pair[1].position);
            for i in 0..=20 {
                let p = a + (b - a) * (i as f32 / 20.0);
                assert!((p.x - 10.0).abs() >= 2.0 || p.z.abs() >= 1.5, "{path:?}");
            }
        }
        let model = tree.parent(humanoid).unwrap().unwrap();
        tree.destroy(model).unwrap();
        assert_eq!(tree.find_path(from, to, Agent::default()).unwrap().len(), 2);
    }

    #[test]
    fn walks_up_to_a_character_at_the_goal_and_away_from_its_own() {
        let mut tree = floor();
        character(&mut tree, [0.0, 2.5, 0.0], [2.0, 5.0, 1.0]);
        character(&mut tree, [20.0, 2.5, 0.0], [2.0, 5.0, 1.0]);
        let (from, to) = (Vec3::new(0.0, 2.0, 0.0), Vec3::new(20.0, 2.0, 0.0));
        assert_eq!(tree.find_path(from, to, Agent::default()).unwrap().len(), 2);
    }
}
