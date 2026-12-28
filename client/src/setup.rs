//! First use: choose an ISO, agree to the notice, and watch Windows install.

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gtk::{gio, glib};

use crate::{
    backend::{Event, Failure, Running, Vm},
    moon::Moon,
    settings,
    window::Ui,
};

const DOWNLOAD: &str = "https://www.microsoft.com/software-download/windows11";

pub struct Setup {
    pub view: adw::NavigationView,
    ui: Weak<Ui>,
    /// The command that is creating the VM.
    running: RefCell<Option<Running>>,
    stopped: Cell<bool>,
}

/// What the user chose for the new VM.
#[derive(Clone)]
struct Wish {
    iso: PathBuf,
    dir: PathBuf,
    memory: u32,
    cpus: u32,
    disk: u32,
}

impl Wish {
    fn arguments(&self, last: &str) -> Vec<String> {
        let mut all = vec!["create".to_owned(), last.to_owned()];
        for (name, value) in [
            ("iso", self.iso.display().to_string()),
            ("dir", self.dir.display().to_string()),
            ("memory", self.memory.to_string()),
            ("cpus", self.cpus.to_string()),
            ("disk", self.disk.to_string()),
        ] {
            all.push(format!("--{name}={value}"));
        }
        all
    }
}

fn page(title: &str, content: &impl IsA<gtk::Widget>, bottom: Option<&gtk::Widget>) -> adw::NavigationPage {
    let clamp = adw::Clamp::builder().maximum_size(560).child(content).margin_top(12).margin_bottom(24).margin_start(12).margin_end(12).build();
    let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).vexpand(true).build();
    let view = adw::ToolbarView::builder().content(&scroll).build();
    view.add_top_bar(&adw::HeaderBar::new());
    if let Some(bottom) = bottom {
        bottom.set_margin_top(12);
        bottom.set_margin_bottom(18);
        view.add_bottom_bar(bottom);
    }
    adw::NavigationPage::builder().title(title).child(&view).build()
}

fn button(label: &str) -> gtk::Button {
    gtk::Button::builder().label(label).halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).build()
}

fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

impl Setup {
    pub fn new(ui: Weak<Ui>) -> Self {
        Self { view: adw::NavigationView::new(), ui, running: RefCell::default(), stopped: Cell::new(false) }
    }

    /// Whether a VM is being created right now.
    pub fn busy(&self) -> bool {
        self.running.borrow().is_some()
    }

    /// Asks before the window closes while a VM is being created.
    pub fn may_close(&self, ui: &Rc<Ui>) -> glib::Propagation {
        if !self.busy() {
            return glib::Propagation::Proceed;
        }
        let dialog = adw::AlertDialog::new(
            Some("Setup isn't finished"),
            Some("Windows keeps installing after you close Selene. Open Selene again to finish the setup."),
        );
        dialog.add_responses(&[("stay", "Keep Open"), ("close", "Close")]);
        dialog.set_close_response("stay");
        let ui = ui.clone();
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&ui.window)).await == "close" {
                if let Some(running) = ui.setup.running.take() {
                    running.interrupt();
                }
                ui.window.destroy();
            }
        });
        glib::Propagation::Stop
    }

    /// Shows the first page that fits this VM, or the lack of one.
    pub fn begin(&self, vm: &Vm) {
        let first = if vm.stage.is_some() { self.unfinished(vm) } else { self.welcome(vm) };
        self.view.replace(&[first]);
    }

    fn welcome(&self, vm: &Vm) -> adw::NavigationPage {
        let new = button("Set Up Windows");
        let existing = gtk::Button::builder().label("I Already Have a VM…").halign(gtk::Align::Center).css_classes(["pill"]).build();
        let buttons = column(12);
        buttons.append(&new);
        buttons.append(&existing);
        let status = adw::StatusPage::builder()
            .icon_name(crate::APP_ID)
            .title("Windows programs, on your desktop")
            .description("Selene installs Windows in a virtual machine. You can then open its programs and games from here.")
            .child(&buttons)
            .build();
        let (ui, vm) = (self.ui.clone(), vm.clone());
        new.connect_clicked(glib::clone!(
            #[strong]
            ui,
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.setup.view.push(&ui.setup.form(&vm));
                }
            }
        ));
        existing.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                glib::spawn_future_local(settings::choose_vm(ui));
            }
        });
        page("Welcome", &status, None)
    }

    fn form(&self, vm: &Vm) -> adw::NavigationPage {
        let (memory, cpus) = settings::computer();
        let iso: Rc<RefCell<Option<PathBuf>>> = Rc::default();
        let dir = Rc::new(RefCell::new(PathBuf::from(&vm.dir)));

        let source = adw::PreferencesGroup::builder().title("Windows").build();
        source.set_description(Some(&format!(
            "You need a Windows 11 ISO that contains Pro, and your own licence. <a href=\"{DOWNLOAD}\">Download it from Microsoft</a>"
        )));
        let iso_row = adw::ActionRow::builder().title("ISO file").subtitle("None chosen").build();
        let choose = gtk::Button::builder().label("Choose…").valign(gtk::Align::Center).build();
        iso_row.add_suffix(&choose);
        iso_row.set_activatable_widget(Some(&choose));
        source.add(&iso_row);

        let place = adw::PreferencesGroup::builder().title("Virtual machine").build();
        let dir_row = adw::ActionRow::builder().title("Folder").subtitle(glib::markup_escape_text(&vm.dir)).build();
        let change = gtk::Button::builder().label("Change…").valign(gtk::Align::Center).build();
        dir_row.add_suffix(&change);
        dir_row.set_activatable_widget(Some(&change));
        let memory = settings::spin("Memory", "In GB. Windows uses it only while it is on", (4, memory - 1), vm.suggested.memory.max(4));
        let cpus = settings::spin("Processors", "CPU cores that Windows may use", (2, cpus.min(64)), vm.suggested.cpus.max(2));
        let disk = settings::spin("Largest disk size", "In GB. It takes only what Windows fills, at first about 21", (64, 8192), 256);
        place.add(&dir_row);
        place.add(&memory);
        place.add(&cpus);
        place.add(&disk);

        let problem = gtk::Label::builder().xalign(0.0).wrap(true).selectable(true).visible(false).css_classes(["card", "notice"]).build();
        let check = button("Check This Computer");
        check.set_sensitive(false);
        let content = column(24);
        content.append(&source);
        content.append(&place);
        content.append(&problem);
        let needed = gtk::Button::builder().label("Show What's Needed").halign(gtk::Align::Center).visible(false).build();
        needed.set_detailed_action_name("win.guide('what-you-need')");
        content.append(&needed);
        let page = page("Set Up Windows", &content, Some(check.upcast_ref()));

        let ui = self.ui.clone();
        choose.connect_clicked(glib::clone!(
            #[strong]
            ui,
            #[strong]
            iso,
            #[weak]
            iso_row,
            #[weak]
            check,
            move |_| {
                let (ui, iso) = (ui.clone(), iso.clone());
                glib::spawn_future_local(async move {
                    let Some(ui) = ui.upgrade() else { return };
                    let Some(path) = choose_iso(&ui).await else { return };
                    iso_row.set_subtitle(&glib::markup_escape_text(&path.display().to_string()));
                    iso.replace(Some(path));
                    check.set_sensitive(true);
                });
            }
        ));
        change.connect_clicked(glib::clone!(
            #[strong]
            ui,
            #[strong]
            dir,
            #[weak]
            dir_row,
            move |_| {
                let (ui, dir) = (ui.clone(), dir.clone());
                glib::spawn_future_local(async move {
                    let Some(ui) = ui.upgrade() else { return };
                    let picker = gtk::FileDialog::builder().title("Choose where to keep the VM").accept_label("Keep It Here").modal(true).build();
                    let Ok(folder) = picker.select_folder_future(Some(&ui.window)).await else { return };
                    let Some(path) = folder.path() else { return };
                    let path = place_in(&path);
                    dir_row.set_subtitle(&glib::markup_escape_text(&path.display().to_string()));
                    dir.replace(path);
                });
            }
        ));
        check.connect_clicked(move |check| {
            let (Some(ui), Some(iso)) = (ui.upgrade(), iso.borrow().clone()) else { return };
            let wish = Wish { iso, dir: dir.borrow().clone(), memory: memory.value() as u32, cpus: cpus.value() as u32, disk: disk.value() as u32 };
            let (check, problem, needed) = (check.clone(), problem.clone(), needed.clone());
            glib::spawn_future_local(async move {
                check.set_sensitive(false);
                check.set_label("Checking…");
                problem.set_visible(false);
                needed.set_visible(false);
                let arguments = wish.arguments("--check");
                let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
                let mut found = Vec::new();
                let answer = ui
                    .selene
                    .run(&arguments, |event| {
                        if let Event::Note(text) = event {
                            found.push(text.clone());
                        }
                    })
                    .await;
                check.set_label("Check This Computer");
                check.set_sensitive(true);
                match answer {
                    Ok(answer) => {
                        let notes = found.join("\n");
                        ui.setup.view.push(&ui.setup.notice(
                            wish,
                            answer["notice"].as_str().unwrap_or_default(),
                            answer["gpu"].as_str().unwrap_or("?"),
                            &notes,
                        ));
                    }
                    Err(failure) => {
                        problem.set_label(&failure.text);
                        problem.set_visible(true);
                        needed.set_visible(failure.is("missing"));
                        ui.announce(&failure.text);
                    }
                }
            });
        });
        page
    }

    /// The notice of `selene create`, which the user has to agree to.
    fn notice(&self, wish: Wish, notice: &str, gpu: &str, notes: &str) -> adw::NavigationPage {
        let content = column(18);
        let ready = adw::PreferencesGroup::builder().title("This computer is ready").build();
        for (title, text) in [
            ("GPU", gpu.to_owned()),
            ("Virtual machine", format!("{} GB memory, {} CPUs, up to {} GB of disk", wish.memory, wish.cpus, wish.disk)),
            ("Folder", wish.dir.display().to_string()),
        ] {
            ready.add(&adw::ActionRow::builder().title(title).subtitle(glib::markup_escape_text(&text)).css_classes(["property"]).build());
        }
        content.append(&ready);
        let text = notice.lines().map(str::trim).collect::<Vec<_>>().join(" ").replace(" - ", "\n\n• ");
        let label = |text: &str| gtk::Label::builder().label(text).xalign(0.0).wrap(true).css_classes(["card", "notice"]).build();
        content.append(&label(&text));
        if !notes.is_empty() {
            content.append(&label(notes));
        }
        let agree = gtk::CheckButton::with_label("I have read this and agree");
        agree.set_halign(gtk::Align::Center);
        let install = button("Install Windows");
        install.set_sensitive(false);
        agree.connect_toggled(glib::clone!(
            #[weak]
            install,
            move |agree| install.set_sensitive(agree.is_active())
        ));
        let ui = self.ui.clone();
        install.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.setup.create(wish.arguments("--yes"));
            }
        });
        let bottom = column(12);
        bottom.append(&agree);
        bottom.append(&install);
        page("Before You Start", &content, Some(bottom.upcast_ref()))
    }

    /// A VM whose setup was interrupted.
    fn unfinished(&self, vm: &Vm) -> adw::NavigationPage {
        let go_on = button("Continue");
        let status = adw::StatusPage::builder()
            .icon_name(crate::APP_ID)
            .title("The setup isn't finished yet")
            .description(match (vm.stage.as_deref(), vm.power.as_str()) {
                (Some("installing"), "off") => {
                    "Windows isn't installed completely. A download goes on where it stopped, but an installation starts again."
                }
                (Some("installing"), _) => "Windows is still installing.",
                _ => "Windows is installed. Selene's drivers come next.",
            })
            .child(&go_on)
            .build();
        let (ui, dir) = (self.ui.clone(), vm.dir.clone());
        go_on.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.setup.create(vec!["create".into(), "--yes".into(), format!("--dir={dir}")]);
            }
        });
        page("Set Up Windows", &status, None)
    }

    /// Continues an unfinished setup with an ISO that the user chooses, as the old one is gone.
    pub fn continue_with_iso(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        glib::spawn_future_local(async move {
            let Some(iso) = choose_iso(&ui).await else { return };
            if !ui.setup.busy() {
                let place = format!("--dir={}", ui.dir());
                ui.setup.create(vec!["create".into(), "--yes".into(), format!("--iso={}", iso.display()), place]);
            }
        });
    }

    fn create(&self, arguments: Vec<String>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let dir = arguments.iter().find_map(|argument| argument.strip_prefix("--dir=")).unwrap_or_default().to_owned();
        let moon = Moon::new(72);
        moon.area.set_halign(gtk::Align::Center);
        moon.show("starting");
        let step = gtk::Label::builder().label("Starting").wrap(true).justify(gtk::Justification::Center).css_classes(["title-2"]).build();
        let about = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).css_classes(["dim-label", "numeric"]).build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list", "steps"]).visible(false).build();
        let content = column(18);
        content.append(&moon.area);
        content.append(&step);
        content.append(&about);
        content.append(&list);
        let stop = gtk::Button::builder().label("Stop").halign(gtk::Align::Center).css_classes(["pill"]).build();
        let shown = page("Installing", &content, Some(stop.upcast_ref()));
        self.view.replace(&[shown]);
        self.stopped.set(false);

        stop.connect_clicked(glib::clone!(
            #[weak]
            ui,
            move |_| {
                let dialog = adw::AlertDialog::new(
                    Some("Stop the setup?"),
                    Some("You can continue later. A download goes on where it stopped, but an installation starts again from the beginning."),
                );
                dialog.add_responses(&[("cancel", "Keep Going"), ("stop", "Stop")]);
                dialog.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
                dialog.set_close_response("cancel");
                glib::spawn_future_local(async move {
                    if dialog.choose_future(Some(&ui.window)).await == "stop" {
                        ui.setup.stopped.set(true);
                        if let Some(running) = &*ui.setup.running.borrow() {
                            running.interrupt();
                        }
                    }
                });
            }
        ));

        let begin = glib::monotonic_time();
        let written = Rc::new(Cell::new(0));
        let detail = Rc::new(RefCell::new(String::new()));
        let ticking = glib::timeout_add_seconds_local(
            1,
            glib::clone!(
                #[strong]
                written,
                #[strong]
                detail,
                move || {
                    about.set_label(&progress((glib::monotonic_time() - begin) / 1_000_000, written.get(), &detail.borrow()));
                    glib::ControlFlow::Continue
                }
            ),
        );
        glib::spawn_future_local(async move {
            let refs: Vec<&str> = arguments.iter().map(String::as_str).collect();
            let answer = ui
                .selene
                .run_with(
                    &refs,
                    |running| {
                        ui.setup.running.replace(Some(running));
                    },
                    |event| match event {
                        Event::Written(bytes) => written.set(*bytes),
                        Event::Detail(text) => {
                            detail.replace(text.clone());
                        }
                        Event::Progress(text) => {
                            detail.replace(String::new());
                            // The step that was shown so far is done.
                            if step.label() != "Starting" {
                                let row = adw::ActionRow::builder().title(glib::markup_escape_text(&step.label())).build();
                                let minutes = (glib::monotonic_time() - begin) / 60_000_000;
                                if minutes > 0 {
                                    row.add_suffix(
                                        &gtk::Label::builder().label(format!("{minutes} min")).css_classes(["dim-label", "caption"]).build(),
                                    );
                                }
                                list.append(&row);
                                list.set_visible(true);
                            }
                            step.set_label(text.lines().next().unwrap_or_default());
                            ui.announce(text);
                        }
                        _ => (),
                    },
                )
                .await;
            ticking.remove();
            moon.show("off");
            if ui.setup.running.take().is_none() {
                return; // the window closed
            }
            match answer {
                Ok(_) => {
                    // The user has just made this one, so open it.
                    if let Err(failure) = ui.selene.run(&["use", "--", &dir], |_| ()).await {
                        ui.explain("The new VM can't be used", &failure).await;
                    }
                    ui.toast("Windows is ready");
                }
                Err(failure) => ui.setup.failed(&ui, &dir, failure).await,
            }
        });
    }

    async fn failed(&self, ui: &Rc<Ui>, dir: &str, failure: Failure) {
        if self.stopped.get() {
            // Windows goes on installing without the command, so turn it off too.
            let _ = ui.act("Stopping", &["stop", "--force", &format!("--dir={dir}")]).await;
        }
        let answer = ui.selene.run(&["status", &format!("--dir={dir}")], |_| ()).await;
        let vm = answer.ok().and_then(|state| serde::Deserialize::deserialize(state).ok()).unwrap_or_else(|| ui.vm.borrow().clone());
        self.begin(&vm);
        if !self.stopped.get() {
            ui.explain("The setup stopped", &failure).await;
        }
    }
}

async fn choose_iso(ui: &Ui) -> Option<PathBuf> {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Disc images"));
    filter.add_suffix("iso");
    let filters = gio::ListStore::from_iter([filter]);
    let picker = gtk::FileDialog::builder().title("Choose a Windows 11 ISO").filters(&filters).modal(true).build();
    picker.open_future(Some(&ui.window)).await.ok()?.path()
}

/// An empty folder is used as it is. In any other one the VM gets its own.
fn place_in(folder: &Path) -> PathBuf {
    let empty = std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none());
    if empty { folder.to_owned() } else { folder.join("selene-windows") }
}

/// The time so far, and how far the step is or how much was written.
fn progress(seconds: i64, written: u64, detail: &str) -> String {
    let time = format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (detail, written) {
        ("", 0) => time,
        ("", _) => format!("{time}, {:.1} GB written", written as f64 / 1e9),
        // The step's name is shown already.
        _ => format!("{time}, {}", detail.rsplit(": ").next().unwrap_or(detail)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_progress() {
        assert_eq!(progress(65, 0, ""), "0:01:05");
        assert_eq!(progress(3725, 9_260_000_000, ""), "1:02:05, 9.3 GB written");
        assert_eq!(progress(65, 5, "Downloaded: 1.2 of 4.8 GB"), "0:01:05, 1.2 of 4.8 GB");
    }

    #[test]
    fn keeps_a_vm_apart_from_other_files() {
        let folder = std::env::temp_dir().join(format!("selene-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(place_in(&folder), folder);
        std::fs::write(folder.join("file"), "").unwrap();
        assert_eq!(place_in(&folder), folder.join("selene-windows"));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
