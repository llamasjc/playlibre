use glow::HasContext;

const CAPS: [u32; 8] = [
    glow::DEPTH_TEST,
    glow::STENCIL_TEST,
    glow::SCISSOR_TEST,
    glow::BLEND,
    glow::CULL_FACE,
    glow::POLYGON_OFFSET_FILL,
    glow::SAMPLE_ALPHA_TO_COVERAGE,
    glow::DEPTH_CLAMP,
];

const UNIFORM_SLOTS: usize = 32;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Attribute {
    pub buffer: glow::Buffer,
    pub count: i32,
    pub format: u32,
    pub integer: bool,
    pub stride: u32,
    pub offset: u32,
    pub step: u32,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Blend {
    pub equation: [u32; 2],
    pub func: [u32; 4],
}

#[derive(Default)]
pub(super) struct Bound {
    caps: [Option<bool>; CAPS.len()],
    program: Option<glow::Program>,
    first_instance: Option<u32>,
    array_buffer: Option<glow::Buffer>,
    index_buffer: Option<glow::Buffer>,
    uniforms: [Option<(glow::Buffer, i32, i32)>; UNIFORM_SLOTS],
    samplers: [Option<Option<glow::Sampler>>; super::MAX_TEXTURE_SLOTS],
    textures: [Option<(u32, glow::Texture, (u32, u32))>; super::MAX_TEXTURE_SLOTS],
    active_texture: Option<u32>,
    attributes: [Option<Attribute>; super::MAX_VERTEX_ATTRIBUTES],
    attributes_on: u32,
    attributes_used: u32,
    color_mask: Option<[bool; 4]>,
    depth_mask: Option<bool>,
    depth_func: Option<u32>,
    front_face: Option<u32>,
    cull_face: Option<u32>,
    blend: Option<Blend>,
    stencil_func: Option<(u32, u32, u32, u32)>,
    stencil_ops: Option<(u32, u32, super::StencilOps)>,
}

fn changed<T: PartialEq>(known: &mut Option<T>, to: T) -> bool {
    if known.as_ref() == Some(&to) {
        return false;
    }
    *known = Some(to);
    true
}

impl Bound {
    pub fn forget(&mut self) {
        *self = Self {
            attributes_on: self.attributes_on,
            attributes_used: self.attributes_used,
            ..Self::default()
        };
    }

    pub unsafe fn cap(&mut self, gl: &glow::Context, cap: u32, on: bool) {
        if let Some(i) = CAPS.iter().position(|c| *c == cap) {
            if !changed(&mut self.caps[i], on) {
                return;
            }
        }
        if on {
            unsafe { gl.enable(cap) };
        } else {
            unsafe { gl.disable(cap) };
        }
    }

    pub fn forget_blending(&mut self) {
        self.caps[3] = None;
        self.color_mask = None;
        self.blend = None;
    }

    pub fn forget_stencil(&mut self) {
        self.stencil_ops = None;
    }

    pub unsafe fn program(&mut self, gl: &glow::Context, program: Option<glow::Program>) {
        if self.program.is_none() || self.program != program {
            self.program = program;
            self.first_instance = None;
            unsafe { gl.use_program(program) };
        }
    }

    pub unsafe fn first_instance(
        &mut self,
        gl: &glow::Context,
        location: Option<&glow::UniformLocation>,
        first: u32,
    ) {
        if location.is_some() && changed(&mut self.first_instance, first) {
            unsafe { gl.uniform_1_u32(location, first) };
        }
    }

    pub unsafe fn index_buffer(&mut self, gl: &glow::Context, buffer: Option<glow::Buffer>) {
        if self.index_buffer.is_none() || self.index_buffer != buffer {
            self.index_buffer = buffer;
            unsafe { gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, buffer) };
        }
    }

    pub unsafe fn buffer_range(
        &mut self,
        gl: &glow::Context,
        target: u32,
        slot: u32,
        buffer: glow::Buffer,
        offset: i32,
        size: i32,
    ) {
        if target == glow::UNIFORM_BUFFER {
            if let Some(known) = self.uniforms.get_mut(slot as usize) {
                if !changed(known, (buffer, offset, size)) {
                    return;
                }
            }
        }
        unsafe { gl.bind_buffer_range(target, slot, Some(buffer), offset, size) };
    }

    pub unsafe fn sampler(
        &mut self,
        gl: &glow::Context,
        slot: u32,
        sampler: Option<glow::Sampler>,
    ) {
        if changed(&mut self.samplers[slot as usize], sampler) {
            unsafe { gl.bind_sampler(slot, sampler) };
        }
    }

    pub unsafe fn texture(
        &mut self,
        gl: &glow::Context,
        slot: u32,
        target: u32,
        texture: glow::Texture,
        levels: (u32, u32),
    ) -> bool {
        if self.textures[slot as usize] == Some((target, texture, levels)) {
            return false;
        }
        for known in &mut self.textures {
            if known.is_some_and(|(_, t, l)| t == texture && l != levels) {
                *known = None;
            }
        }
        self.textures[slot as usize] = Some((target, texture, levels));
        unsafe { self.active_texture(gl, slot) };
        unsafe { gl.bind_texture(target, Some(texture)) };
        true
    }

    pub unsafe fn active_texture(&mut self, gl: &glow::Context, slot: u32) {
        if changed(&mut self.active_texture, slot) {
            unsafe { gl.active_texture(glow::TEXTURE0 + slot) };
        }
    }

    pub unsafe fn attribute(&mut self, gl: &glow::Context, location: u32, to: Attribute) {
        let bit = 1 << location;
        self.attributes_used |= bit;
        if self.attributes_on & bit == 0 {
            self.attributes_on |= bit;
            unsafe { gl.enable_vertex_attrib_array(location) };
        }
        let known = &mut self.attributes[location as usize];
        let step = known.map(|k| k.step);
        if !changed(known, to) {
            return;
        }
        if changed(&mut self.array_buffer, to.buffer) {
            unsafe { gl.bind_buffer(glow::ARRAY_BUFFER, Some(to.buffer)) };
        }
        let (stride, offset) = (to.stride as i32, to.offset as i32);
        if to.integer {
            unsafe { gl.vertex_attrib_pointer_i32(location, to.count, to.format, stride, offset) };
        } else {
            unsafe {
                gl.vertex_attrib_pointer_f32(location, to.count, to.format, true, stride, offset)
            };
        }
        if step != Some(to.step) {
            unsafe { gl.vertex_attrib_divisor(location, to.step) };
        }
    }

    pub fn unused_attribute(&mut self, location: u32) {
        self.attributes_used &= !(1 << location);
    }

    pub unsafe fn drop_attributes(&mut self, gl: &glow::Context) {
        let mut spare = self.attributes_on & !self.attributes_used;
        self.attributes_on &= self.attributes_used;
        while spare != 0 {
            unsafe { gl.disable_vertex_attrib_array(spare.trailing_zeros()) };
            spare &= spare - 1;
        }
    }

    pub unsafe fn color_mask(&mut self, gl: &glow::Context, to: [bool; 4]) {
        if changed(&mut self.color_mask, to) {
            unsafe { gl.color_mask(to[0], to[1], to[2], to[3]) };
        }
    }

    pub unsafe fn depth_mask(&mut self, gl: &glow::Context, to: bool) {
        if changed(&mut self.depth_mask, to) {
            unsafe { gl.depth_mask(to) };
        }
    }

    pub unsafe fn depth_func(&mut self, gl: &glow::Context, to: u32) {
        if changed(&mut self.depth_func, to) {
            unsafe { gl.depth_func(to) };
        }
    }

    pub unsafe fn front_face(&mut self, gl: &glow::Context, to: u32) {
        if changed(&mut self.front_face, to) {
            unsafe { gl.front_face(to) };
        }
    }

    pub unsafe fn cull_face(&mut self, gl: &glow::Context, to: u32) {
        if changed(&mut self.cull_face, to) {
            unsafe { gl.cull_face(to) };
        }
    }

    pub unsafe fn blend(&mut self, gl: &glow::Context, to: Blend) {
        if changed(&mut self.blend, to) {
            let ([color, alpha], [a, b, c, d]) = (to.equation, to.func);
            unsafe { gl.blend_equation_separate(color, alpha) };
            unsafe { gl.blend_func_separate(a, b, c, d) };
        }
    }

    pub unsafe fn stencil_func(
        &mut self,
        gl: &glow::Context,
        face: u32,
        f: u32,
        reference: u32,
        mask: u32,
    ) {
        if changed(&mut self.stencil_func, (face, f, reference, mask)) {
            unsafe { gl.stencil_func_separate(face, f, reference as i32, mask) };
        }
    }

    pub unsafe fn stencil_ops(
        &mut self,
        gl: &glow::Context,
        face: u32,
        mask: u32,
        ops: &super::StencilOps,
    ) {
        if changed(&mut self.stencil_ops, (face, mask, ops.clone())) {
            unsafe { gl.stencil_mask_separate(face, mask) };
            unsafe { gl.stencil_op_separate(face, ops.fail, ops.depth_fail, ops.pass) };
        }
    }
}
