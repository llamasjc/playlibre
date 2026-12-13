use std::sync::mpsc::{Receiver, Sender, channel};

use bevy_egui::egui::{
    self, Color32, Key, Modifiers, RichText, Stroke,
    text::{ByteIndex, CCursor, CCursorRange, LayoutJob, TextFormat},
};
use playlibre_analyze::{Analyzer, Completion, Diagnostic, SEP};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};
use playlibre_script::names;

use crate::theme;

enum Job {
    Tree(String),
    Check { name: String, source: String, module: bool, scripts: Vec<(String, String, bool)> },
    Complete { req: u64, name: String, source: String, module: bool, at: (u32, u32) },
}

enum Reply {
    Checked { name: String, problems: Vec<Diagnostic> },
    Completed { req: u64, items: Vec<Completion> },
}

struct Worker {
    jobs: Sender<Job>,
    replies: Receiver<Reply>,
}

impl Worker {
    fn start() -> Option<Worker> {
        let (jobs, rx) = channel::<Job>();
        let (tx, replies) = channel();
        std::thread::Builder::new()
            .name("luau-check".into())
            .spawn(move || {
                let Ok(mut a) = Analyzer::new() else { return };
                while let Ok(mut job) = rx.recv() {
                    while let Ok(next) = rx.try_recv() {
                        let skip = matches!(
                            (&job, &next),
                            (Job::Check { .. }, Job::Check { .. })
                                | (Job::Complete { .. }, Job::Complete { .. })
                        );
                        if !skip {
                            run(&mut a, job, &tx);
                        }
                        job = next;
                    }
                    run(&mut a, job, &tx);
                }
            })
            .ok()?;
        Some(Worker { jobs, replies })
    }
}

fn run(a: &mut Analyzer, job: Job, tx: &Sender<Reply>) {
    match job {
        Job::Tree(text) => a.tree(&text),
        Job::Check { name, source, module, scripts } => {
            for (path, src, module) in &scripts {
                a.set(path, src, *module);
            }
            a.set(&name, &source, module);
            let problems = a.check(&name);
            let _ = tx.send(Reply::Checked { name, problems });
        }
        Job::Complete { req, name, source, module, at } => {
            a.set(&name, &source, module);
            let items = a.complete(&name, at.0, at.1);
            let _ = tx.send(Reply::Completed { req, items });
        }
    }
}

struct Popup {
    items: Vec<Completion>,
    selected: usize,
    start: usize,
}

#[derive(Default)]
pub struct ScriptCheck {
    worker: Option<Worker>,
    script: Option<InstanceId>,
    name: String,
    module: bool,
    problems: Vec<Diagnostic>,
    sent: Option<String>,
    edited: f64,
    tree_len: usize,
    tree_at: f64,
    req: u64,
    asked: Option<(u64, usize)>,
    popup: Option<Popup>,
    popup_rect: Option<egui::Rect>,
    jump: Option<usize>,
}

impl ScriptCheck {
    pub fn update(&mut self, tree: &InstanceTree, id: InstanceId, source: &str, now: f64) {
        if self.worker.is_none() {
            self.worker = Worker::start();
        }
        if self.script != Some(id) {
            *self = ScriptCheck { worker: self.worker.take(), ..Default::default() };
            self.script = Some(id);
            self.name = path(tree, id);
            self.module = tree.class(id).is_ok_and(|c| c == ClassKind::ModuleScript);
        }
        let Some(worker) = &self.worker else { return };
        while let Ok(reply) = worker.replies.try_recv() {
            match reply {
                Reply::Checked { name, problems } if name == self.name => self.problems = problems,
                Reply::Completed { req, items } if self.asked.is_some_and(|(r, _)| r == req) => {
                    let start = self.asked.take().map(|(_, s)| s).unwrap_or(0);
                    self.popup = (!items.is_empty()).then_some(Popup { items, selected: 0, start });
                }
                _ => {}
            }
        }
        if tree.len() != self.tree_len || now - self.tree_at > 5.0 {
            self.tree_len = tree.len();
            self.tree_at = now;
            let _ = worker.jobs.send(Job::Tree(tree_text(tree)));
        }
        if self.sent.as_deref() != Some(source) && (self.sent.is_none() || now - self.edited > 0.4) {
            self.sent = Some(source.to_owned());
            let scripts = scripts(tree, id);
            let job = Job::Check {
                name: self.name.clone(),
                source: source.to_owned(),
                module: self.module,
                scripts,
            };
            let _ = worker.jobs.send(job);
        }
    }

    pub fn problems(&self) -> &[Diagnostic] {
        &self.problems
    }

    pub fn go_to(&mut self, source: &str, line: u32, column: u32) {
        self.jump = Some(char_index(source, line_starts(source), line, column));
    }

    fn ask(&mut self, source: &str, cursor: usize) {
        let Some(worker) = &self.worker else { return };
        self.req += 1;
        let start = word_start(source, cursor);
        self.asked = Some((self.req, start));
        let at = line_col(source, cursor);
        let job = Job::Complete {
            req: self.req,
            name: self.name.clone(),
            source: source.to_owned(),
            module: self.module,
            at,
        };
        let _ = worker.jobs.send(job);
    }

    pub fn code(
        &mut self,
        ui: &mut egui::Ui,
        source: &mut String,
        now: f64,
    ) -> (bool, egui::text_edit::TextEditOutput) {
        let id = egui::Id::new("script-code");
        let shown = self.popup.as_ref().map(|p| filtered(p, source, ui.ctx(), id).len()).unwrap_or(0);
        let (mut down, mut up, mut accept, mut close, mut ask) = (false, false, false, false, false);
        ui.input_mut(|i| {
            if shown > 0 {
                down = i.consume_key(Modifiers::NONE, Key::ArrowDown);
                up = i.consume_key(Modifiers::NONE, Key::ArrowUp);
                accept =
                    i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Tab);
                close = i.consume_key(Modifiers::NONE, Key::Escape);
            }
            ask = i.consume_key(Modifiers::COMMAND, Key::Space);
        });
        if let Some(p) = &mut self.popup {
            if down {
                p.selected = (p.selected + 1).min(shown.saturating_sub(1));
            }
            if up {
                p.selected = p.selected.saturating_sub(1);
            }
        }
        if close {
            self.popup = None;
        }

        let problems = &self.problems;
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
            let mut job = marked(ui, buf.as_str(), problems);
            job.wrap.max_width = wrap;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let mut output = egui::TextEdit::multiline(source)
            .id(id)
            .code_editor()
            .lock_focus(true)
            .desired_width(f32::INFINITY)
            .desired_rows(24)
            .layouter(&mut layouter)
            .show(ui);
        let mut changed = output.response.changed();
        if changed {
            self.edited = now;
        }
        let cursor = output.cursor_range.map(|r| r.primary.index.0);

        if let Some(at) = self.jump.take() {
            output.state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(at))));
            output.state.clone().store(ui.ctx(), id);
            ui.memory_mut(|m| m.request_focus(id));
            let rect = output.galley.pos_from_cursor(CCursor::new(at)).translate(output.galley_pos.to_vec2());
            ui.scroll_to_rect(rect, Some(egui::Align::Center));
        }

        if let Some(cursor) = cursor {
            let before = source.chars().nth(cursor.wrapping_sub(1)).filter(|_| cursor > 0);
            if ask {
                self.ask(source, cursor);
            } else if changed {
                match before {
                    Some('.' | ':') => self.ask(source, cursor),
                    Some(c) if is_word(c) => {
                        if self.popup.is_none() && word_start(source, cursor) + 1 == cursor {
                            self.ask(source, cursor);
                        }
                    }
                    _ => {
                        self.popup = None;
                        self.asked = None;
                    }
                }
            }
            if self.popup.as_ref().is_some_and(|p| cursor < p.start || word_start(source, cursor) != p.start)
            {
                self.popup = None;
            }
        }
        let over = self.popup_rect.zip(ui.ctx().pointer_hover_pos()).is_some_and(|(r, p)| r.contains(p));
        if !output.response.has_focus() && !over {
            self.popup = None;
        }

        let mut picked = None;
        if let (Some(p), Some(cursor)) = (&self.popup, cursor) {
            let list = filtered(p, source, ui.ctx(), id);
            if list.is_empty() {
                self.popup = None;
            } else {
                let selected = p.selected.min(list.len() - 1);
                if accept {
                    picked = Some(list[selected].clone());
                }
                let rect = output.galley.pos_from_cursor(CCursor::new(cursor));
                let pos = output.galley_pos + rect.left_bottom().to_vec2() + egui::vec2(0.0, 2.0);
                let area = egui::Area::new(egui::Id::new("script-complete"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(pos)
                    .show(ui.ctx(), |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            ui.set_max_width(420.0);
                            let first = selected.saturating_sub(9);
                            for (i, item) in list.iter().enumerate().skip(first).take(10) {
                                let mut text = RichText::new(&item.label).monospace();
                                if item.deprecated {
                                    text = text.strikethrough();
                                }
                                let row = ui.horizontal(|ui| {
                                    let r = ui.selectable_label(i == selected, text);
                                    if !item.detail.is_empty() {
                                        ui.label(
                                            RichText::new(short(&item.detail)).small().color(theme::MUTED),
                                        );
                                    }
                                    r
                                });
                                if row.inner.clicked() {
                                    picked = Some((*item).clone());
                                }
                            }
                        });
                    });
                self.popup_rect = Some(area.response.rect);
            }
        }
        if let (Some(item), Some(cursor)) = (picked, cursor) {
            let start = self.popup.as_ref().map(|p| p.start).unwrap_or(cursor);
            let at = insert(source, start, cursor, &item);
            output.state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(at))));
            output.state.clone().store(ui.ctx(), id);
            ui.memory_mut(|m| m.request_focus(id));
            self.popup = None;
            self.edited = now;
            changed = true;
        }

        if let Some(pos) = output.response.hover_pos() {
            let at = output.galley.cursor_from_pos(pos - output.galley_pos).index.0;
            let byte = source.char_indices().nth(at).map(|(b, _)| b).unwrap_or(source.len());
            let starts = line_starts(source);
            if let Some(d) = problem_at(&self.problems, &starts, byte) {
                output.response.response.clone().on_hover_text_at_pointer(&d.message);
            }
        }
        (changed, output)
    }
}

fn filtered<'a>(p: &'a Popup, source: &str, ctx: &egui::Context, id: egui::Id) -> Vec<&'a Completion> {
    let cursor = egui::TextEdit::load_state(ctx, id)
        .and_then(|s| s.cursor.char_range())
        .map(|r| r.primary.index.0)
        .unwrap_or(p.start);
    let word: String = source.chars().skip(p.start).take(cursor.saturating_sub(p.start)).collect();
    let word = word.to_lowercase();
    let mut first: Vec<&Completion> = Vec::new();
    let mut rest = Vec::new();
    for item in &p.items {
        let label = item.label.to_lowercase();
        if label.starts_with(&word) {
            first.push(item);
        } else if !word.is_empty() && label.contains(&word) {
            rest.push(item);
        }
    }
    first.extend(rest);
    if first.len() == 1 && first[0].label == word {
        first.clear();
    }
    first
}

fn insert(source: &mut String, start: usize, cursor: usize, item: &Completion) -> usize {
    let byte = |i: usize| source.char_indices().nth(i).map(|(b, _)| b).unwrap_or(source.len());
    let (mut a, b) = (byte(start), byte(cursor));
    let mut text = item.text().to_owned();
    if item.colon && a > 0 && source[..a].ends_with('.') {
        a -= 1;
        text.insert(0, ':');
    }
    let mut back = 0;
    if item.call && !source[b..].starts_with('(') {
        text.push_str("()");
        back = item.args as usize;
    }
    source.replace_range(a..b, &text);
    source[..a].chars().count() + text.chars().count() - back
}

fn short(text: &str) -> String {
    if text.chars().count() > 60 {
        format!("{}…", text.chars().take(59).collect::<String>())
    } else {
        text.to_owned()
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn word_start(source: &str, cursor: usize) -> usize {
    let chars: Vec<char> = source.chars().take(cursor).collect();
    let mut i = chars.len();
    while i > 0 && is_word(chars[i - 1]) {
        i -= 1;
    }
    i
}

fn line_starts(source: &str) -> Vec<usize> {
    std::iter::once(0).chain(source.match_indices('\n').map(|(i, _)| i + 1)).collect()
}

fn line_col(source: &str, cursor: usize) -> (u32, u32) {
    let byte = source.char_indices().nth(cursor).map(|(b, _)| b).unwrap_or(source.len());
    let line_start = source[..byte].rfind('\n').map(|i| i + 1).unwrap_or(0);
    (source[..line_start].matches('\n').count() as u32, (byte - line_start) as u32)
}

fn byte_at(starts: &[usize], len: usize, line: u32, column: u32) -> usize {
    starts.get(line as usize).map(|s| (s + column as usize).min(len)).unwrap_or(len)
}

fn char_index(source: &str, starts: Vec<usize>, line: u32, column: u32) -> usize {
    let mut b = byte_at(&starts, source.len(), line, column);
    while !source.is_char_boundary(b) {
        b -= 1;
    }
    source[..b].chars().count()
}

fn span(d: &Diagnostic, starts: &[usize], source: &str) -> (usize, usize) {
    let mut a = byte_at(starts, source.len(), d.start.0, d.start.1);
    let mut b = byte_at(starts, source.len(), d.end.0, d.end.1).max(a);
    while !source.is_char_boundary(a) {
        a -= 1;
    }
    while !source.is_char_boundary(b) {
        b += 1;
    }
    if a == b {
        b = source[a..].char_indices().nth(1).map(|(i, _)| a + i).unwrap_or(source.len());
        if source[a..b].starts_with('\n') || a == b {
            a = source[..a].char_indices().last().map(|(i, _)| i).unwrap_or(a);
        }
    }
    (a, b)
}

fn problem_at<'a>(list: &'a [Diagnostic], starts: &[usize], byte: usize) -> Option<&'a Diagnostic> {
    list.iter().filter(|d| !d.warning).chain(list.iter().filter(|d| d.warning)).find(|d| {
        let a = byte_at(starts, usize::MAX, d.start.0, d.start.1);
        let b = byte_at(starts, usize::MAX, d.end.0, d.end.1).max(a + 1);
        (a..b).contains(&byte)
    })
}

fn marked(ui: &egui::Ui, text: &str, problems: &[Diagnostic]) -> LayoutJob {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let color =
        ui.visuals().override_text_color.unwrap_or_else(|| ui.visuals().widgets.inactive.text_color());
    let starts = line_starts(text);
    let mut marks = vec![0u8; text.len() + 1];
    for d in problems {
        let (a, b) = span(d, &starts, text);
        let level = if d.warning { 1 } else { 2 };
        for m in &mut marks[a..b] {
            *m = (*m).max(level);
        }
    }
    let mut job = LayoutJob { text: text.to_owned(), ..Default::default() };
    let mut i = 0;
    while i < text.len() {
        let level = marks[i];
        let mut j = i + 1;
        while j < text.len() && (marks[j] == level || !text.is_char_boundary(j)) {
            j += 1;
        }
        let underline = match level {
            2 => Stroke::new(1.5, theme::RED),
            1 => Stroke::new(1.5, theme::AMBER),
            _ => Stroke::NONE,
        };
        job.sections.push(egui::text::LayoutSection {
            leading_space: 0.0,
            byte_range: ByteIndex(i)..ByteIndex(j),
            format: TextFormat { font_id: font.clone(), color, underline, ..Default::default() },
        });
        i = j;
    }
    job
}

pub fn path(tree: &InstanceTree, id: InstanceId) -> String {
    let root = tree.root();
    let mut names = Vec::new();
    let mut at = Some(id);
    while let Some(i) = at {
        if i == root {
            break;
        }
        names.push(tree.name(i).unwrap_or_default().to_owned());
        at = tree.parent(i).ok().flatten();
    }
    names.push("game".into());
    names.reverse();
    names.join(&SEP.to_string())
}

fn tree_text(tree: &InstanceTree) -> String {
    let mut out = String::new();
    let mut stack = vec![(tree.root(), "game".to_owned())];
    while let Some((id, at)) = stack.pop() {
        for &child in tree.children(id).unwrap_or(&[]) {
            let p = format!("{at}{SEP}{}", tree.name(child).unwrap_or_default());
            let class = tree.class(child).map(names::class_name).unwrap_or("Instance");
            out.push_str(&p);
            out.push('\t');
            out.push_str(class);
            out.push('\n');
            stack.push((child, p));
        }
    }
    out
}

fn scripts(tree: &InstanceTree, open: InstanceId) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    let mut stack = vec![(tree.root(), "game".to_owned())];
    while let Some((id, at)) = stack.pop() {
        for &child in tree.children(id).unwrap_or(&[]) {
            let p = format!("{at}{SEP}{}", tree.name(child).unwrap_or_default());
            let class = tree.class(child).ok();
            if child != open
                && matches!(class, Some(ClassKind::Script | ClassKind::LocalScript | ClassKind::ModuleScript))
                && let Ok(PropertyValue::String(src)) = tree.get(child, Property::Source)
            {
                out.push((p.clone(), src, class == Some(ClassKind::ModuleScript)));
            }
            stack.push((child, p));
        }
    }
    out
}

pub fn row_color(d: &Diagnostic) -> Color32 {
    if d.warning { theme::AMBER } else { theme::RED }
}
