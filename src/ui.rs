use crate::{
    apps, clean,
    rules::Mode::{self, *},
    scan::{self, Item, Progress},
    size,
};
use eframe::egui::{self as e, Color32 as C, RichText as T, Ui};
use std::{
    path::PathBuf,
    sync::{
        atomic::Ordering::Relaxed,
        mpsc::{self, Receiver},
        Arc,
    },
    time::Duration,
};
type Disk = (PathBuf, u64, u64);
enum ResultView {
    Cleaned(clean::Cleanup),
    Recovery(Vec<trash::TrashItem>),
    Drives(Vec<Disk>),
    Files(Vec<Item>),
    Processes(Vec<Group>),
    Report(String, Vec<String>),
    Force(apps::App),
}
enum Confirm {
    Restore,
    Batch(Vec<apps::App>),
    Clean,
    Close(apps::App, bool),
}
const ACCENT: C = C::from_gray(244);
const INK: C = C::from_gray(17);
const CARD: C = C::from_gray(31);

use std::collections::{HashMap, HashSet};
#[derive(Default)]
struct Group {
    description: Option<String>,
    key: String,
    rows: Vec<apps::App>,
    ram: u64,
    cpu: f32,
}
fn app_card(ui: &mut Ui, rows: &[apps::App], kept: bool, description: Option<&str>) {
    let a = &rows[0];
    ui.set_max_width(350.);
    ui.strong(if rows.len() > 1 {
        format!("{}   /   {} processes", a.name, rows.len())
    } else {
        format!("{}   /   PID {}", a.name, a.pid)
    });
    let hint = crate::guide::hint(&a.name);
    if let Some((purpose, _)) = hint {
        ui.label(purpose);
        ui.weak("Identified by file name");
    } else if let Some(text) = description {
        ui.label(text);
        ui.weak("Description supplied by the executable");
    } else {
        ui.label("No description available. The process name alone does not identify its purpose.");
    }
    ui.separator();
    ui.strong(crate::guide::advice(rows, kept));
    if let Some((_, risk)) = hint {
        ui.label(risk);
    } else {
        ui.label("Leave it running unless you recognize it and have saved your work.");
    }
    ui.small(if a.path.is_empty() {
        "Path unavailable"
    } else {
        a.path.as_str()
    });
}
fn selectable(a: &apps::App, keep: &[String]) -> bool {
    a.allowed() && !keep.contains(&a.name.to_lowercase())
}
fn toggle(rows: &[apps::App], keep: &[String], chosen: &mut HashSet<u32>, checked: bool) {
    for a in rows {
        if checked && selectable(a, keep) {
            chosen.insert(a.pid);
        } else {
            chosen.remove(&a.pid);
        }
    }
}

type AppRow<'a> = (&'a Group, Option<&'a apps::App>);
fn pick_app(
    visible: &[AppRow],
    n: usize,
    mods: e::Modifiers,
    checked: bool,
    keep: &[String],
    chosen: &mut HashSet<u32>,
    anchor: &mut Option<(u32, bool)>,
) {
    let id = |(g, child): AppRow| (child.unwrap_or(&g.rows[0]).pid, child.is_none());
    let start = anchor.and_then(|key| visible.iter().position(|&r| id(r) == key));
    let range = mods.shift && start.is_some();
    if !range {
        *anchor = Some(id(visible[n]));
    }
    let first = if range { start.unwrap_or(n) } else { n };
    if range && !mods.ctrl {
        chosen.clear()
    }
    for k in first.min(n)..=first.max(n) {
        let (group, child) = visible[k];
        // An expanded header inside a range is already represented by its visible children.
        if child.is_none()
            && k != first
            && k != n
            && visible.get(k + 1).is_some_and(|(_, c)| c.is_some())
        {
            continue;
        }
        let rows = child.map_or(group.rows.as_slice(), std::slice::from_ref);
        toggle(rows, keep, chosen, range || checked);
    }
}
fn grouped(apps: Vec<apps::App>) -> Vec<Group> {
    let mut groups = HashMap::new();
    for a in apps {
        let key = if a.path.is_empty() {
            format!("?:{}", a.name)
        } else {
            a.path.clone()
        }
        .to_lowercase();
        let g = groups.entry(key.clone()).or_insert_with(|| Group {
            key,
            ..Default::default()
        });
        g.ram += a.ram;
        g.cpu += a.cpu;
        g.rows.push(a);
    }
    let mut out: Vec<_> = groups.into_values().collect();
    out.sort_by(|a, b| b.ram.cmp(&a.ram).then(a.key.cmp(&b.key)));
    out
}
#[derive(Clone, Copy)]
enum Pick {
    All(bool),
    Row {
        n: usize,
        shift: bool,
        ctrl: bool,
        checkbox: bool,
    },
}
fn select(files: &mut [Item], anchor: &mut Option<usize>, pick: Pick) -> (usize, u64) {
    let mut remaining = HashMap::new();
    for i in files.iter().filter(|i| i.group != 0) {
        *remaining.entry(i.group).or_insert(0usize) += 1;
    }
    let mut count = 0;
    let mut bytes = 0;
    let (lo, hi, mark, retain) = match pick {
        Pick::All(v) => {
            *anchor = None;
            (0, files.len(), v, false)
        }
        Pick::Row {
            n,
            shift,
            ctrl,
            checkbox,
        } => {
            let first = if shift { anchor.unwrap_or(n) } else { n };
            if !shift || anchor.is_none() {
                *anchor = Some(n)
            }
            let mark = if shift && first != n {
                !checkbox || files[first].selected
            } else if ctrl || checkbox {
                !files[n].selected
            } else {
                true
            };
            (first.min(n), first.max(n), mark, ctrl || checkbox)
        }
    };
    // Reserve one unchecked copy, preserving existing choices when extending a selection.
    for (n, i) in files.iter_mut().enumerate() {
        if !(lo..=hi).contains(&n) {
            i.selected &= retain
        } else if !mark {
            i.selected = false
        }
        if i.selected && i.group != 0 {
            *remaining.get_mut(&i.group).unwrap() -= 1
        }
    }
    for (n, i) in files.iter_mut().enumerate() {
        if mark && !i.selected && (lo..=hi).contains(&n) {
            i.selected = if let Some(left) = remaining.get_mut(&i.group) {
                if *left > 1 {
                    *left -= 1;
                    true
                } else {
                    false
                }
            } else {
                true
            };
        }
        if i.selected {
            count += 1;
            bytes += i.size
        }
    }
    (count, bytes)
}
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct FindKey {
    mode: Mode,
    disk: usize,
    filter: u64,
}
fn prune(files: &mut Vec<Item>, removed: &HashSet<PathBuf>) {
    if removed.is_empty() {
        return;
    }
    files.retain(|i| !removed.contains(&i.path));
    if files.first().is_some_and(|i| i.group != 0) {
        let mut singles = HashSet::new();
        for group in files.chunk_by(|a, b| a.group == b.group) {
            if group.len() == 1 {
                singles.insert(group[0].group);
            }
        }
        files.retain(|i| !singles.contains(&i.group));
    }
}
pub struct Runner {
    cache: HashMap<FindKey, Vec<Item>>,
    active: Option<FindKey>,
    recovery: Vec<trash::TrashItem>,
    mode: Mode,
    disks: Vec<Disk>,
    disk: usize,
    days: u64,
    min: u64,
    duplicate_min: u64,
    files: Vec<Item>,
    apps: Vec<Group>,
    expanded: HashSet<String>,
    chosen: HashSet<u32>,
    app_anchor: Option<(u32, bool)>,
    anchor: Option<usize>,
    keep: Vec<String>,
    filter: String,
    progress: Arc<Progress>,
    rx: Option<Receiver<Result<ResultView, String>>>,
    status: String,
    errors: Vec<String>,
    ask: Option<Confirm>,
    scanning: bool,
    exit_prompt: bool,
    selected: usize,
    bytes: u64,
    eligible: usize,
}
fn primary(label: &str) -> e::Button<'_> {
    e::Button::new(T::new(label).strong().color(INK))
        .fill(ACCENT)
        .min_size(e::vec2(112., 34.))
}
impl Runner {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let mut style = (*cc.egui_ctx.style()).clone();
        style.visuals = e::Visuals::dark();
        style.visuals.panel_fill = INK;
        style.visuals.window_fill = CARD;
        style.visuals.selection.bg_fill = C::from_gray(76);
        style.visuals.selection.stroke.color = ACCENT;
        style.visuals.hyperlink_color = ACCENT;
        style.visuals.text_cursor.stroke.color = ACCENT;
        style.visuals.warn_fg_color = ACCENT;
        style.visuals.error_fg_color = ACCENT;
        style.visuals.widgets.inactive.bg_fill = CARD;
        style.visuals.widgets.inactive.weak_bg_fill = CARD;
        style.spacing.item_spacing = e::vec2(10., 9.);
        style.spacing.button_padding = e::vec2(12., 7.);
        style
            .text_styles
            .insert(e::TextStyle::Body, e::FontId::proportional(15.));
        cc.egui_ctx.set_style(style);
        let mut s = Self::empty(
            cc.storage
                .and_then(|v| eframe::get_value(v, "keep"))
                .unwrap_or_default(),
        );
        s.start("Finding drives", |_| Ok(ResultView::Drives(scan::drives())));
        s
    }
    fn empty(keep: Vec<String>) -> Self {
        Self {
            recovery: vec![],
            mode: Temp,
            cache: HashMap::new(),
            active: None,
            disks: vec![],
            disk: 0,
            days: 30,
            min: 500,
            duplicate_min: 0,
            files: vec![],
            apps: vec![],
            expanded: Default::default(),
            chosen: Default::default(),
            app_anchor: None,
            anchor: None,
            keep,
            filter: String::new(),
            progress: Default::default(),
            rx: None,
            status: String::new(),
            errors: vec![],
            ask: None,
            scanning: false,
            exit_prompt: false,
            selected: 0,
            bytes: 0,
            eligible: 0,
        }
    }
    fn key(&self) -> FindKey {
        FindKey {
            mode: self.mode,
            disk: self.disk,
            filter: match self.mode {
                Large => self.min,
                Duplicates => self.duplicate_min,
                _ => self.days,
            },
        }
    }
    fn remember(&mut self) {
        if let Some(key) = self.active.take() {
            for i in &mut self.files {
                i.selected = false;
            }
            self.cache.insert(key, std::mem::take(&mut self.files));
        }
    }
    fn recall(&mut self) {
        let key = self.key();
        if let Some(files) = self.cache.remove(&key) {
            self.active = Some(key);
            self.files = files;
            self.eligible = self.files.len();
            if key.mode == Duplicates {
                self.eligible -= self.files.chunk_by(|a, b| a.group == b.group).count();
            }
            let bytes = self.files.iter().map(|i| i.size).sum();
            let suffix = if self.status.is_empty() {
                String::new()
            } else {
                format!("   /   {}", self.status)
            };
            self.status = format!(
                "Saved scan   /   {} files   /   {}{suffix}",
                self.files.len(),
                size(bytes)
            );
        }
    }
    fn clear(&mut self) {
        self.remember();
        self.recovery.clear();
        self.files.clear();
        self.apps.clear();
        self.app_anchor = None;
        self.chosen.clear();
        self.selected = 0;
        self.anchor = None;
        self.bytes = 0;
        self.errors.clear();
        self.status.clear();
        self.ask = None;
    }
    fn start(
        &mut self,
        msg: &str,
        f: impl FnOnce(&Progress) -> Result<ResultView, String> + Send + 'static,
    ) {
        self.status = msg.into();
        self.progress = Default::default();
        let g = self.progress.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(f(&g));
        });
    }
    fn poll(&mut self, ctx: &e::Context) {
        let Some(rx) = &self.rx else { return };
        let result = match rx.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
            Err(_) => Err("Worker stopped unexpectedly".into()),
        };
        self.rx = None;
        self.status = match result {
            Err(e) => e,
            Ok(ResultView::Drives(v)) => {
                self.disks = v;
                if self.disks.is_empty() {
                    "No local drives found".into()
                } else {
                    String::new()
                }
            }
            Ok(ResultView::Recovery(items)) => {
                if self.progress.stopped() {
                    "Preview cancelled".into()
                } else {
                    self.recovery = items;
                    format!("{} items   /   All drives", self.recovery.len())
                }
            }
            Ok(ResultView::Files(v)) => {
                if self.progress.stopped() {
                    "Scan cancelled".into()
                } else {
                    if self.mode.personal() {
                        let key = self.key();
                        self.cache
                            .retain(|k, _| k.mode != key.mode || k.disk != key.disk);
                        self.active = Some(key);
                    }
                    self.files = v;
                    let total = self.files.iter().map(|i| i.size).sum();
                    self.eligible = self.files.len();
                    if self.mode == Duplicates {
                        self.eligible -= self.files.chunk_by(|a, b| a.group == b.group).count()
                    }
                    if self.mode.temp() {
                        self.selected = self.files.len();
                        self.bytes = total
                    }
                    format!(
                        "{} {}   /   {}   /   {} skipped",
                        self.files.len(),
                        if self.mode == Recover {
                            "identical copies"
                        } else {
                            "files"
                        },
                        size(total),
                        self.progress.skipped.load(Relaxed)
                    )
                }
            }
            Ok(ResultView::Processes(v)) => {
                let total: usize = v.iter().map(|g| g.rows.len()).sum();
                self.apps = v;
                format!(
                    "{total} processes   /   {} apps   /   Memory, highest first",
                    self.apps.len()
                )
            }
            Ok(ResultView::Cleaned(report)) => {
                for files in self.cache.values_mut() {
                    prune(files, &report.removed)
                }
                self.errors = report.errors;
                report.message
            }
            Ok(ResultView::Report(s, v)) => {
                self.errors = v;
                s
            }
            Ok(ResultView::Force(a)) => {
                self.ask = Some(Confirm::Close(a, true));
                "Still running".into()
            }
        };
    }
    fn scan(&mut self) {
        self.clear();
        let m = self.mode;
        if m == Recover {
            self.scanning = true;
            self.start("Reading Recycle Bin", |g| {
                crate::recover::preview(g).map(ResultView::Recovery)
            });
            return;
        }
        if m == Apps {
            self.start("Sampling apps", |_| {
                let mut groups = grouped(apps::list());
                for g in &mut groups {
                    let a = &g.rows[0];
                    if crate::guide::hint(&a.name).is_none() {
                        g.description = crate::guide::description(&a.path)
                    }
                }
                Ok(ResultView::Processes(groups))
            });
            return;
        }
        let drive = self.disks[self.disk].0.clone();
        let n = match m {
            Large => self.min,
            Duplicates => self.duplicate_min,
            _ => self.days,
        };
        self.scanning = true;
        self.start("Scanning", move |g| {
            scan::run(m, &drive, n, g).map(ResultView::Files)
        });
    }
    fn clean(&mut self) {
        let m = self.mode;
        let drive = self
            .disks
            .get(self.disk)
            .map(|d| d.0.clone())
            .unwrap_or_default();
        let files = if m.personal() {
            self.files
                .iter()
                .filter(|i| i.selected || m == Duplicates)
                .cloned()
                .collect()
        } else {
            std::mem::take(&mut self.files)
                .into_iter()
                .filter(|i| i.selected)
                .collect()
        };
        self.clear();
        self.start("Cleaning", move |g| {
            if m == Recover {
                return clean::purge_matches(files, g).map(|(s, v)| ResultView::Report(s, v));
            }
            clean::run(m, &drive, files, g).map(ResultView::Cleaned)
        });
    }
    fn dialog(&mut self, ctx: &e::Context) {
        let Some(q) = self.ask.take() else { return };
        let text = match &q {
            Confirm::Restore=>format!("Restore all {} listed items to their original locations? This includes earlier deletions from other apps. Existing files and folders will be skipped.",self.recovery.len()),
            Confirm::Batch(rows)=>format!("Request normal close for {} processes? Save your work first. Unresponsive apps will stay open.",rows.len()),
Confirm::Clean if self.mode==Recover=>format!("Permanently delete {} selected Recycle Bin copies ({})? Runner will compare each pair again. Files at their original paths stay untouched.",self.selected,size(self.bytes)),
Confirm::Clean => format!(
                "{} {} files ({})?",
                if self.mode == Bin {
                    "Permanently delete"
                } else {
                    "Move to the Recycle Bin:"
                },
                self.selected,
                size(self.bytes)
            ),
            Confirm::Close(a, force) => format!(
                "{} {} (PID {})?\n{}\n{}",
                if *force {
                    "Force quit"
                } else {
                    "Request close for"
                },
                a.name,
                a.pid,
                a.path,
                if *force {
                    "Normal close timed out. Unsaved work may be lost."
                } else {
                    "Save your work before closing."
                }
            ),
        };
        let mut yes = false;
        let mut cancel = ctx.input(|i| i.key_pressed(e::Key::Escape));
        e::Window::new("Confirm action")
            .anchor(e::Align2::CENTER_CENTER, [0., 0.])
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_width(390.);
                ui.label(text);
                if matches!(q,Confirm::Clean) && self.mode==Duplicates {
                    ui.label("Identical files can serve different projects or apps. Check their locations before recycling.");
                }
                if let Confirm::Batch(rows) = &q {
                    e::ScrollArea::vertical().max_height(220.).show(ui, |ui| {
                        for a in rows {
                            ui.strong(format!("{}   /   PID {}", a.name, a.pid));
                            ui.small(&a.path);
                        }
                    });
                }
                ui.horizontal(|ui| {
                    cancel |= ui.button("Cancel").clicked();
                    yes = ui.add(primary("Confirm")).clicked();
                });
            });
        if cancel {
            return;
        }
        if !yes {
            self.ask = Some(q);
            return;
        }
        match q {
            Confirm::Clean => self.clean(),
            Confirm::Restore => {
                let items = std::mem::take(&mut self.recovery);
                self.clear();
                self.start("Restoring", move |g| {
                    let (s, errors) = crate::recover::run(items, g);
                    Ok(ResultView::Report(s, errors))
                })
            }
            Confirm::Batch(rows) => {
                let keep = self.keep.clone();
                self.clear();
                self.start("Requesting normal close", move |_| {
                    let mut closed = 0;
                    let mut skipped = vec![];
                    for a in rows {
                        let reason = match apps::close(&a, false, &keep) {
                            Ok(true) => {
                                closed += 1;
                                continue;
                            }
                            Ok(false) => "Still running".into(),
                            Err(e) => e,
                        };
                        skipped.push(format!("{} (PID {})   /   {reason}", a.name, a.pid));
                    }
                    Ok(ResultView::Report(
                        format!(
                            "{closed} closed   /   {} skipped. Refresh for new readings.",
                            skipped.len()
                        ),
                        skipped,
                    ))
                })
            }
            Confirm::Close(a, force) => {
                let keep = self.keep.clone();
                self.apps.clear();
                self.app_anchor = None;
                self.chosen.clear();
                self.start("Waiting for app", move |_| {
                    if apps::close(&a, force, &keep)? {
                        Ok(ResultView::Report(
                            "App closed. Refresh for new readings.".into(),
                            vec![],
                        ))
                    } else {
                        Ok(ResultView::Force(a))
                    }
                })
            }
        }
    }
    fn sidebar(&mut self, ui: &mut Ui) {
        ui.add_space(14.);
        ui.label(T::new("»  Runner").size(28.).strong().color(ACCENT));
        ui.add_space(14.);
        for (title, modes) in [
            ("CLEAN", vec![Temp, Windows, Bin]),
            ("FIND", vec![Videos, Screenshots, Large, Duplicates]),
            ("MANAGE", vec![Recover, Apps]),
        ] {
            ui.label(T::new(title).small().weak());
            for m in modes {
                let active = self.mode == m;
                if ui
                    .add_sized(
                        [158., 32.],
                        e::Button::new(T::new(m.title()).color(if active {
                            ACCENT
                        } else {
                            C::LIGHT_GRAY
                        }))
                        .fill(if active {
                            C::from_gray(60)
                        } else {
                            C::TRANSPARENT
                        }),
                    )
                    .clicked()
                    && !active
                {
                    self.clear();
                    self.mode = m;
                    if matches!(m, Apps | Recover) {
                        self.scan()
                    }
                }
            }
            ui.add_space(5.);
        }
        ui.weak("v1.0   /   Local only");
    }
    fn controls(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(T::new(self.mode.title()).size(30.).strong().color(ACCENT));
            ui.with_layout(e::Layout::right_to_left(e::Align::Center), |ui| {
                if !matches!(self.mode, Apps | Recover) {
                    let old = self.disk;
                    e::ComboBox::from_id_salt("drive")
                        .selected_text(
                            self.disks
                                .get(old)
                                .map(|d| d.0.display().to_string())
                                .unwrap_or_default(),
                        )
                        .show_ui(ui, |ui| {
                            for (n, (p, free, _)) in self.disks.iter().enumerate() {
                                ui.selectable_value(
                                    &mut self.disk,
                                    n,
                                    format!("{}    {} free", p.display(), size(*free)),
                                );
                            }
                        });
                    if self.disk != old {
                        self.clear()
                    }
                    ui.weak("Drive");
                }
            });
        });
        ui.add_space(4.);
        if self.mode == Recover {
            if !self.files.is_empty() {
                ui.label("Only byte-identical Recycle Bin copies are shown. Select copies to permanently delete. Refresh to return to the full bin.");
            } else {
                ui.label("Restore all drives or compare recycled files with their original paths. Cleaning starts with a preview.");
            }
            ui.add_space(6.);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!self.recovery.is_empty(), primary("Restore all"))
                    .clicked()
                {
                    self.ask = Some(Confirm::Restore)
                }
                if ui.add_enabled(!self.recovery.is_empty(),e::Button::new("Clean recovered files")).on_hover_text("Find identical copies at the original paths. Review matches before deleting.").clicked(){
                    let items=std::mem::take(&mut self.recovery);
                    self.clear();
                    self.scanning=true;
                    self.start("Comparing files", move |g|clean::find_matches(items,g).map(ResultView::Files));
                }
                if ui.button("Refresh").clicked() {
                    self.scan()
                }
            });
            return;
        }
        ui.label(match self.mode{
 Recover=>unreachable!(),
 Temp|Windows=>"Only .tmp, .temp, .etl and .dmp files at least 24 hours old. Cleaning is permanent.",
 Bin=>"Only individual files are shown. Folders are skipped. Deletion is permanent.",
 Videos|Screenshots=>"Sorted by size. Recognized app, game and project folders are excluded. Open files to review them.",
 Large=>"Media, documents and archives only. Recognized app, game and project folders are excluded.",
 Duplicates=>"Media, documents and archives only. Skips developer tools and recognized project folders. One copy stays unchecked.",
 Apps=>"Ctrl+click toggles an app or PID. Shift+click selects a range. Protected and kept processes are skipped."});
        ui.add_space(6.);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.mode == Apps || !self.disks.is_empty(),
                    primary(if self.mode == Apps {
                        "Refresh"
                    } else if self.active.is_some() || self.cache.contains_key(&self.key()) {
                        "Rescan"
                    } else {
                        "Start scan"
                    }),
                )
                .clicked()
            {
                self.scan()
            }
            match self.mode {
                Videos | Screenshots => {
                    ui.label("Older than");
                    if ui
                        .add(
                            e::DragValue::new(&mut self.days)
                                .range(0..=36500)
                                .suffix(" days"),
                        )
                        .changed()
                    {
                        self.clear()
                    }
                }
                Duplicates => {
                    ui.label("Minimum size");
                    if ui
                        .add(
                            e::DragValue::new(&mut self.duplicate_min)
                                .range(0..=10000000)
                                .suffix(" MiB"),
                        )
                        .changed()
                    {
                        self.clear()
                    }
                    ui.weak("0 includes small files");
                }
                Large => {
                    ui.label("At least");
                    if ui
                        .add(
                            e::DragValue::new(&mut self.min)
                                .range(1..=10000000)
                                .suffix(" MiB"),
                        )
                        .changed()
                    {
                        self.clear()
                    }
                }
                Apps => {
                    ui.add(e::TextEdit::singleline(&mut self.filter).hint_text("Filter processes"));
                }
                _ => {}
            }
        });
    }
    fn processes(&mut self, ui: &mut Ui) {
        let f = self.filter.to_lowercase();

        let mut visible = vec![];
        for g in &self.apps {
            if !g.rows[0].name.to_lowercase().contains(&f) {
                continue;
            }
            visible.push((g, None));
            if g.rows.len() > 1 && self.expanded.contains(&g.key) {
                visible.extend(g.rows.iter().map(|a| (g, Some(a))))
            }
        }
        ui.horizontal(|ui| {
            ui.label(format!("{} selected", self.chosen.len()));
            if ui
                .add_enabled(!self.chosen.is_empty(), e::Button::new("Clear"))
                .clicked()
            {
                self.app_anchor = None;
                self.chosen.clear()
            }
            ui.with_layout(e::Layout::right_to_left(e::Align::Center), |ui| {
                if ui
                    .add_enabled(!self.chosen.is_empty(), primary("Close selected"))
                    .clicked()
                {
                    let rows: Vec<_> = self
                        .apps
                        .iter()
                        .flat_map(|g| &g.rows)
                        .filter(|a| self.chosen.contains(&a.pid) && selectable(a, &self.keep))
                        .cloned()
                        .collect();
                    if !rows.is_empty() {
                        self.ask = Some(Confirm::Batch(rows))
                    }
                }
            });
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            for (label, width) in [
                ("App / PID", (ui.available_width() - 420.).max(150.)),
                ("Memory", 78.),
                ("CPU", 52.),
                ("Policy", 100.),
            ] {
                ui.add_sized([width, 18.], e::Label::new(T::new(label).weak().small()));
            }
        });
        e::ScrollArea::vertical().show_rows(ui, 34., visible.len(), |ui, r| {
            for n in r {
                let (g, child) = visible[n];
                let a = child.unwrap_or(&g.rows[0]);
                let parent = child.is_none() && g.rows.len() > 1;
                let key = a.name.to_lowercase();
                let mut kept = self.keep.contains(&key);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.;

                    let width = (ui.available_width() - 420.).max(150.);
                    let rows = if parent {
                        g.rows.as_slice()
                    } else {
                        std::slice::from_ref(a)
                    };
                    let available = rows.iter().filter(|a| selectable(a, &self.keep)).count();
                    let marked = rows.iter().filter(|a| self.chosen.contains(&a.pid)).count();
                    let mut checked = available > 0 && marked == available;
                    let indent = if child.is_some() { 24. } else { 0. };
                    if child.is_some() {
                        let (rect, _) =
                            ui.allocate_exact_size(e::vec2(18., 30.), e::Sense::hover());
                        let pt = rect.center();
                        let stroke = e::Stroke::new(1_f32, C::from_gray(110));
                        let end = if g.rows.last().is_some_and(|last| last.pid == a.pid) {
                            0.
                        } else {
                            22.
                        };
                        ui.painter()
                            .line_segment([pt - e::vec2(0., 21.), pt + e::vec2(0., end)], stroke);
                        ui.painter()
                            .line_segment([pt, pt + e::vec2(10., 0.)], stroke);
                    }
                    let check = ui.allocate_ui_with_layout(
                        e::vec2(20., 30.),
                        e::Layout::left_to_right(e::Align::Center),
                        |ui| {
                            if available > 0
                                && ui
                                    .add(
                                        e::Checkbox::without_text(&mut checked)
                                            .indeterminate(marked > 0 && marked < available),
                                    )
                                    .on_hover_text(if parent {
                                        "Select eligible processes in this app"
                                    } else {
                                        "Select this process"
                                    })
                                    .changed()
                            {
                                pick_app(
                                    &visible,
                                    n,
                                    ui.input(|i| i.modifiers),
                                    checked,
                                    &self.keep,
                                    &mut self.chosen,
                                    &mut self.app_anchor,
                                );
                            }
                        },
                    );
                    let w = width - indent - check.response.rect.width() - 6.;
                    if parent {
                        let open = self.expanded.contains(&g.key);
                        let title = format!("{} ({})", a.name, g.rows.len());
                        let (rect, response) =
                            ui.allocate_exact_size(e::vec2(w, 30.), e::Sense::click());
                        let color = if response.hovered() {
                            C::from_gray(56)
                        } else {
                            CARD
                        };
                        ui.painter().rect_filled(rect, 4., color);
                        let center = e::pos2(rect.left() + 13., rect.center().y);
                        let mut points = vec![e::vec2(-3., -5.), e::vec2(2., 0.), e::vec2(-3., 5.)];
                        if open {
                            for v in &mut points {
                                *v = e::vec2(-v.y, v.x)
                            }
                        }
                        ui.painter().add(e::Shape::line(
                            points.into_iter().map(|v| center + v).collect(),
                            e::Stroke::new(1.7_f32, ACCENT),
                        ));
                        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                        painter.text(
                            center + e::vec2(13., 0.),
                            e::Align2::LEFT_CENTER,
                            &title,
                            e::FontId::proportional(14.),
                            ACCENT,
                        );
                        if response
                            .on_hover_ui(|ui| app_card(ui, rows, kept, g.description.as_deref()))
                            .clicked()
                        {
                            let mods = ui.input(|i| i.modifiers);
                            if mods.ctrl || mods.shift {
                                if available > 0 {
                                    pick_app(
                                        &visible,
                                        n,
                                        mods,
                                        !checked,
                                        &self.keep,
                                        &mut self.chosen,
                                        &mut self.app_anchor,
                                    );
                                }
                            } else if open {
                                self.expanded.remove(&g.key);
                            } else {
                                self.expanded.insert(g.key.clone());
                            }
                        }
                    } else {
                        let title = if child.is_some() {
                            format!("PID {}", a.pid)
                        } else {
                            format!("{} · {}", a.name, a.pid)
                        };
                        let hit = ui
                            .add_sized(
                                [w, 30.],
                                e::Label::new(&title)
                                    .truncate()
                                    .selectable(false)
                                    .sense(e::Sense::click()),
                            )
                            .on_hover_ui(|ui| app_card(ui, rows, kept, g.description.as_deref()));
                        if hit.clicked() && available > 0 {
                            pick_app(
                                &visible,
                                n,
                                ui.input(|i| i.modifiers),
                                !checked,
                                &self.keep,
                                &mut self.chosen,
                                &mut self.app_anchor,
                            )
                        }
                    }
                    ui.add_sized(
                        [78., 30.],
                        e::Label::new(size(if parent { g.ram } else { a.ram })),
                    );
                    ui.add_sized(
                        [52., 30.],
                        e::Label::new(format!("{:.1}%", if parent { g.cpu } else { a.cpu })),
                    );
                    ui.add_sized(
                        [100., 30.],
                        e::Label::new(if kept {
                            "Keep"
                        } else if parent {
                            if available == 0 {
                                "Read only"
                            } else {
                                "Group"
                            }
                        } else {
                            a.status
                        })
                        .truncate(),
                    )
                    .on_hover_ui(|ui| app_card(ui, rows, kept, g.description.as_deref()));
                    if child.is_none() && ui.checkbox(&mut kept, "Always keep").changed() {
                        if kept {
                            self.chosen.retain(|pid| {
                                !self
                                    .apps
                                    .iter()
                                    .flat_map(|g| &g.rows)
                                    .any(|a| a.pid == *pid && a.name.to_lowercase() == key)
                            });
                            self.app_anchor = None;
                            self.keep.push(key)
                        } else {
                            self.keep.retain(|k| k != &key)
                        }
                    }
                    if !parent
                        && ui
                            .add_enabled(!kept && a.allowed(), e::Button::new("Close"))
                            .clicked()
                    {
                        self.ask = Some(Confirm::Close(a.clone(), false))
                    }
                });
            }
        });
    }
    fn pick(&mut self, pick: Pick) {
        (self.selected, self.bytes) = select(&mut self.files, &mut self.anchor, pick);
    }

    fn results(&mut self, ui: &mut Ui) {
        if self.files.is_empty() {
            return;
        }
        if ui.is_enabled()
            && ui
                .memory(|m| m.focused())
                .and_then(|id| e::TextEdit::load_state(ui.ctx(), id))
                .is_none()
            && ui.input_mut(|i| i.consume_key(e::Modifiers::CTRL, e::Key::A))
        {
            self.pick(Pick::All(true))
        }
        ui.horizontal(|ui| {
            let mut all = self.selected == self.eligible;
            if ui
                .checkbox(
                    &mut all,
                    if self.mode == Duplicates {
                        "All extra copies"
                    } else {
                        "All"
                    },
                )
                .changed()
            {
                self.pick(Pick::All(all))
            }
            ui.label(format!(
                "{} selected   /   {}",
                self.selected,
                size(self.bytes)
            ));
            ui.with_layout(e::Layout::right_to_left(e::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        self.selected > 0,
                        primary(if self.mode == Recover {
                            "Delete bin copies"
                        } else if self.mode.personal() {
                            "Recycle selected"
                        } else {
                            "Delete permanently"
                        }),
                    )
                    .clicked()
                {
                    if self.mode.temp() {
                        self.clean()
                    } else {
                        self.ask = Some(Confirm::Clean)
                    }
                }
            });
        });
        ui.weak("Ctrl+A  Select all     /     Shift+click  Range     /     Ctrl+click  Toggle");
        ui.separator();
        e::ScrollArea::vertical()
            .id_salt(self.mode.title())
            .show_rows(ui, 44., self.files.len(), |ui, r| {
                for n in r {
                    let i = &self.files[n];
                    let mut checked = i.selected;
                    let mut row_click = false;
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut checked, "");
                        let region = ui.vertical(|ui| {
                            ui.set_width((ui.available_width() - 210.).max(100.));
                            let name = i.path.file_name().unwrap_or_default().to_string_lossy();
                            ui.add(
                                e::Label::new(
                                    T::new(if i.group > 0 {
                                        format!("#{}    {name}", i.group)
                                    } else {
                                        name.into_owned()
                                    })
                                    .strong(),
                                )
                                .truncate()
                                .selectable(false),
                            );
                            ui.add(
                                e::Label::new(T::new(i.path.display().to_string()).weak().small())
                                    .truncate()
                                    .selectable(false),
                            );
                        });
                        let hit = ui
                            .interact(
                                region.response.rect,
                                ui.id().with(("pick", n)),
                                e::Sense::click(),
                            )
                            .on_hover_text(i.path.display().to_string());
                        row_click = hit.clicked();
                        if i.selected || hit.hovered() {
                            ui.painter().rect_filled(
                                hit.rect.expand(2.),
                                3.,
                                C::from_white_alpha(if i.selected { 22 } else { 12 }),
                            );
                        }
                        ui.add_sized([90., 32.], e::Label::new(size(i.size)))
                            .on_hover_text(format!("{} bytes", i.size));
                        if !matches!(self.mode, Bin | Recover) {
                            ui.weak(format!("{}d", i.days));
                        }
                        if matches!(self.mode, Videos | Screenshots) && ui.button("Open").clicked()
                        {
                            let path = i.path.clone();
                            std::thread::spawn(move || {
                                if scan::plain(&path) {
                                    let _ = e_open(&path);
                                }
                            });
                        }
                    });

                    if checked != i.selected || row_click {
                        let mods = ui.input(|i| i.modifiers);
                        self.pick(Pick::Row {
                            n,
                            shift: mods.shift,
                            ctrl: mods.ctrl,
                            checkbox: checked != i.selected,
                        })
                    }
                }
            });
    }
}

fn e_open(path: &std::path::Path) -> bool {
    use windows::{
        core::HSTRING,
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };
    unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            &HSTRING::from(path.as_os_str()),
            None,
            None,
            SW_SHOWNORMAL,
        )
        .0 as usize
            > 32
    }
}
fn intercept_close(ctx: &e::Context, scanning: bool) -> bool {
    let prompt = scanning && ctx.input(|i| i.viewport().close_requested());
    if prompt {
        ctx.send_viewport_cmd(e::ViewportCommand::CancelClose);
    }
    prompt
}
impl eframe::App for Runner {
    fn save(&mut self, s: &mut dyn eframe::Storage) {
        eframe::set_value(s, "keep", &self.keep)
    }
    fn update(&mut self, ctx: &e::Context, _: &mut eframe::Frame) {
        if intercept_close(ctx, self.scanning) {
            self.exit_prompt = true;
        }
        self.poll(ctx);
        if self.rx.is_none() {
            self.scanning = false;
        }

        let enabled = !self.exit_prompt && self.ask.is_none() && self.rx.is_none();
        e::SidePanel::left("nav")
            .resizable(false)
            .exact_width(196.)
            .frame(e::Frame::none().fill(CARD).inner_margin(17.))
            .show(ctx, |ui| {
                ui.add_enabled_ui(enabled, |ui| self.sidebar(ui));
            });
        e::CentralPanel::default()
            .frame(e::Frame::none().fill(INK).inner_margin(26.))
            .show(ctx, |ui| {
                ui.add_enabled_ui(enabled, |ui| self.controls(ui));
                ui.add_space(12.);
                if self.rx.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if self.progress.hashing.load(Relaxed) {
                            if self.progress.sampling.load(Relaxed) {
                                "Sampling"
                            } else {
                                "Verifying"
                            }
                        } else {
                            &self.status
                        });
                        if self.mode != Apps {
                            let count = self.progress.count.load(Relaxed);
                            if self.progress.hashing.load(Relaxed) {
                                ui.label(format!(
                                    "{count} / {} files   ·   {} read",
                                    self.progress.total.load(Relaxed),
                                    size(self.progress.bytes_read.load(Relaxed))
                                ));
                            } else {
                                if self.mode == Recover {
                                    if self.progress.total.load(Relaxed) == 0 {
                                        ui.weak("Reading bin entries");
                                    } else {
                                        ui.label(format!(
                                            "{count} / {} items",
                                            self.progress.total.load(Relaxed)
                                        ));
                                    }
                                } else {
                                    ui.label(format!("{count} checked"));
                                }
                            }
                            if ui
                                .add_enabled(!self.exit_prompt, e::Button::new("Cancel"))
                                .clicked()
                            {
                                self.progress.stop.store(true, Relaxed)
                            }
                        }
                    });
                    return;
                }
                if self.mode.personal() && self.active.is_none() {
                    self.recall();
                }
                ui.add_enabled_ui(!self.exit_prompt && self.ask.is_none(), |ui| {
                    if self.status.is_empty() {
                        if let Some((p, free, total)) = self.disks.get(self.disk) {
                            e::Frame::none()
                                .fill(CARD)
                                .rounding(10.)
                                .inner_margin(22.)
                                .show(ui, |ui| {
                                    ui.label(
                                        T::new(format!("{}     {} free", p.display(), size(*free)))
                                            .size(22.),
                                    );
                                    ui.add(
                                        e::ProgressBar::new(
                                            1. - *free as f32 / (*total).max(1) as f32,
                                        )
                                        .fill(ACCENT)
                                        .desired_height(7.),
                                    );
                                    ui.weak(format!("{} total capacity", size(*total)));
                                });
                            ui.add_space(12.);
                            ui.weak("Start a scan to preview file names, paths and sizes.");
                        }
                    } else {
                        ui.colored_label(ACCENT, &self.status);
                    }
                    ui.add_space(8.);
                    if self.active.is_some() {
                        if !self.errors.is_empty() {
                            ui.collapsing(
                                format!("{} skipped — show details", self.errors.len()),
                                |ui| {
                                    e::ScrollArea::vertical()
                                        .id_salt("find_errors")
                                        .max_height(105.)
                                        .show_rows(ui, 22., self.errors.len(), |ui, r| {
                                            for n in r {
                                                let line = &self.errors[n];
                                                ui.add(
                                                    e::Label::new(line.replace('\n', "   /   "))
                                                        .truncate(),
                                                )
                                                .on_hover_text(line);
                                            }
                                        });
                                },
                            );
                        }
                        if self.files.is_empty() {
                            ui.weak("No matches left. Rescan to check for new files.");
                        } else {
                            self.results(ui)
                        }
                    } else if self.mode == Recover && !self.recovery.is_empty() {
                        ui.weak("Original locations");
                        e::ScrollArea::vertical().id_salt("restore_list").show_rows(
                            ui,
                            24.,
                            self.recovery.len(),
                            |ui, r| {
                                for index in r {
                                    let path =
                                        self.recovery[index].original_path().display().to_string();
                                    ui.add_sized(
                                        [ui.available_width(), 24.],
                                        e::Label::new(&path).truncate(),
                                    )
                                    .on_hover_text(path);
                                }
                            },
                        );
                    } else if self.mode == Apps && self.errors.is_empty() {
                        self.processes(ui)
                    } else if !self.errors.is_empty() {
                        if self.mode == Apps {
                            e::ScrollArea::vertical().show(ui, |ui| {
                                for s in &self.errors {
                                    ui.label(s);
                                }
                            });
                        } else {
                            ui.weak("Skipped items   /   Hover for the full path");
                            e::ScrollArea::vertical().show_rows(
                                ui,
                                46.,
                                self.errors.len(),
                                |ui, r| {
                                    for n in r {
                                        let line = &self.errors[n];
                                        let (reason, path) =
                                            line.split_once('\n').unwrap_or((line, ""));
                                        ui.add(e::Label::new(T::new(reason).strong()).truncate())
                                            .on_hover_text(reason);
                                        ui.add(
                                            e::Label::new(T::new(path).small().weak()).truncate(),
                                        )
                                        .on_hover_text(path);
                                    }
                                },
                            );
                        }
                    } else {
                        self.results(ui)
                    }
                });
            });
        if self.exit_prompt {
            e::Window::new("Close Runner?").anchor(e::Align2::CENTER_CENTER,[0.,0.]).collapsible(false).resizable(false).show(ctx,|ui|{
 ui.set_width(370.);
 ui.label(if self.scanning{"Runner is still scanning. Closing now will stop the scan and discard the results."}else{"The scan has ended. Close Runner and discard the results?"});
 ui.horizontal(|ui|{
 if ui.add(primary(if self.scanning{"Keep scanning"}else{"Stay in Runner"})).clicked()||ctx.input(|i|i.key_pressed(e::Key::Escape)){self.exit_prompt=false;}
 if ui.button(if self.scanning{"Stop scan and exit"}else{"Exit Runner"}).clicked(){
 self.progress.stop.store(true,Relaxed);self.scanning=false;self.exit_prompt=false;
 ctx.send_viewport_cmd(e::ViewportCommand::Close);
 }
 });
 });
        }
        self.dialog(ctx)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn file(group: usize) -> Item {
        Item {
            group,
            size: 10,
            selected: false,
            path: PathBuf::new(),
            stamp: 0,
            created: 0,
            days: 0,
            bin: None,
            verified: None,
        }
    }
    fn click(n: usize, shift: bool, ctrl: bool) -> Pick {
        Pick::Row {
            n,
            shift,
            ctrl,
            checkbox: false,
        }
    }
    #[test]
    fn remember_find_results() {
        let mut app = Runner::empty(vec![]);
        app.mode = Videos;
        app.files = vec![Item {
            selected: true,
            ..file(0)
        }];
        app.active = Some(app.key());
        app.clear();
        app.mode = Large;
        app.recall();
        assert!(app.files.is_empty());
        app.mode = Videos;
        app.disk = 1;
        app.recall();
        assert!(app.files.is_empty());
        app.disk = 0;
        app.days = 5;
        app.recall();
        assert!(app.files.is_empty());
        app.days = 30;
        app.recall();
        assert_eq!(app.files.len(), 1);
        assert!(!app.files[0].selected);
        assert_eq!(app.eligible, 1);
        assert!(app.rx.is_none());
    }
    #[test]
    fn prune_successes_only() {
        let row = |n: &str, g| Item {
            path: n.into(),
            ..file(g)
        };
        let mut videos = vec![row("gone", 0), row("locked", 0)];
        let mut dup = vec![
            row("gone", 1),
            row("alone", 1),
            row("locked", 2),
            row("keep", 2),
        ];
        let deleted = HashSet::from([PathBuf::from("gone")]);
        prune(&mut videos, &deleted);
        prune(&mut dup, &deleted);
        assert_eq!(videos.len(), 1);
        assert!(videos[0].path.ends_with("locked"));
        assert_eq!(dup.len(), 2);
        assert!(dup.iter().all(|i| i.group == 2));
    }
    #[test]
    fn ranges_and_toggles() {
        let mut v = vec![file(0); 8];
        let mut a = None;
        assert_eq!(select(&mut v, &mut a, click(3, false, false)), (1, 10));
        assert_eq!(select(&mut v, &mut a, click(6, true, false)), (4, 40));
        assert!(v[3..=6].iter().all(|i| i.selected));
        assert_eq!(select(&mut v, &mut a, click(1, true, false)), (3, 30));
        assert!(v[1..=3].iter().all(|i| i.selected));
        assert_eq!(select(&mut v, &mut a, click(2, false, true)), (2, 20));
        assert_eq!(select(&mut v, &mut a, Pick::All(true)), (8, 80));
        assert_eq!(select(&mut v, &mut a, Pick::All(false)), (0, 0));
        assert!(a.is_none());
    }
    #[test]
    fn preserve_duplicate() {
        let mut v = vec![file(1), file(1), file(2), file(2), file(2)];
        let mut a = None;
        select(&mut v, &mut a, click(1, false, false));
        assert_eq!(select(&mut v, &mut a, Pick::All(true)), (3, 30));
        assert!(!v[0].selected);
        select(&mut v, &mut a, click(0, false, false));
        assert_eq!(select(&mut v, &mut a, click(4, true, false)), (3, 30));
        assert!(!v[1].selected && !v[4].selected);
    }
    #[test]
    fn scan_exit_guard() {
        for scanning in [true, false] {
            let ctx = e::Context::default();
            let mut input = e::RawInput::default();
            input
                .viewports
                .get_mut(&e::ViewportId::ROOT)
                .unwrap()
                .events
                .push(e::ViewportEvent::Close);
            let output = ctx.run(input, |ctx| {
                assert_eq!(intercept_close(ctx, scanning), scanning);
            });
            assert_eq!(
                output.viewport_output[&e::ViewportId::ROOT]
                    .commands
                    .iter()
                    .any(|command| matches!(command, e::ViewportCommand::CancelClose)),
                scanning
            );
        }
    }
    #[test]
    fn manual_selection() {
        let app = |pid, status| apps::App {
            name: "a.exe".into(),
            path: String::new(),
            pid,
            ram: 0,
            cpu: 0.,
            start: 1,
            status,
        };
        let rows = [
            app(1, "Safe to close"),
            app(2, "Protected"),
            app(3, "Safe to close"),
        ];
        let group = Group {
            rows: rows.to_vec(),
            ..Default::default()
        };
        let extra = Group {
            rows: vec![app(4, "Safe to close")],
            ..Default::default()
        };
        let list = [
            (&group, None),
            (&group, Some(&rows[0])),
            (&group, Some(&rows[1])),
            (&group, Some(&rows[2])),
            (&extra, None),
        ];
        let mut selected = HashSet::new();
        let mut anchor = None;
        let mut pick = |n, mods, checked| {
            pick_app(&list, n, mods, checked, &[], &mut selected, &mut anchor);
            selected.clone()
        };
        assert_eq!(pick(0, e::Modifiers::CTRL, true), HashSet::from([1, 3]));
        assert_eq!(pick(1, e::Modifiers::CTRL, false), HashSet::from([3]));
        assert_eq!(pick(4, e::Modifiers::SHIFT, true), HashSet::from([1, 3, 4]));
        assert_eq!(pick(3, e::Modifiers::SHIFT, false), HashSet::from([1, 3]));
        assert_eq!(pick(4, e::Modifiers::CTRL, true), HashSet::from([1, 3, 4]));
        assert_eq!(pick(3, e::Modifiers::SHIFT, false), HashSet::from([3, 4]));
        assert_eq!(
            pick(1, e::Modifiers::CTRL | e::Modifiers::SHIFT, true),
            HashSet::from([1, 3, 4])
        );
        selected.clear();
        toggle(&rows, &[], &mut selected, true);
        assert_eq!(selected, HashSet::from([1, 3]));
        toggle(&rows[..1], &[], &mut selected, false);
        assert_eq!(selected, HashSet::from([3]));
        toggle(&rows, &["a.exe".into()], &mut selected, true);
        assert!(selected.is_empty());
    }
    #[test]
    fn app_groups_sum_usage() {
        let app = |path: &str, pid: u32| apps::App {
            name: "A.exe".into(),
            path: path.into(),
            pid,
            ram: 20,
            cpu: 1.5,
            start: 1,
            status: "Ask",
        };
        let groups = grouped(vec![
            app("D:/A.exe", 1),
            app("C:/a.exe", 2),
            app("C:/A.exe", 3),
        ]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].rows.len(), 2);
        assert_eq!(groups[0].ram, 40);
        assert_eq!(groups[0].cpu, 3.);
    }
}
