//! The main window: Windows' state, the programs, and what is being done.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::{gio, glib};
use serde::Deserialize;

use crate::{
    add,
    backend::{App, Event, Failure, Selene, Vm},
    gpu,
    library::{Library, spinner},
    moon::Moon,
    settings, setup,
    store::Store,
};

pub struct Ui {
    pub window: adw::ApplicationWindow,
    pub selene: Rc<Selene>,
    pub vm: RefCell<Vm>,
    /// False until the first answer from `selene status`.
    seen: Cell<bool>,
    pages: gtk::Stack,
    toasts: adw::ToastOverlay,
    library: Rc<Library>,
    banner: adw::Banner,
    activities: gtk::Box,
    state: State,
    pub store: Store,
    apps: RefCell<Vec<App>>,
    apps_known: Cell<bool>,
    /// Programs that are being opened, so that a double click opens one.
    opening: RefCell<HashSet<String>>,
    refreshing: Cell<bool>,
    /// The connection to the single windows ended without being asked to.
    lost: Cell<bool>,
    /// Commands of this client that end or replace a session on purpose.
    changing: Cell<u32>,
    /// The user has cut the power, so a command that was starting Windows fails as expected.
    pub cut: Cell<bool>,
    pub setup: setup::Setup,
}

/// The button with the moon, and what it opens.
struct State {
    moon: Moon,
    label: gtk::Label,
    button: gtk::MenuButton,
    title: gtk::Label,
    about: gtk::Label,
    start: gtk::Button,
    stop: gtk::Button,
    force: gtk::Button,
    desktop: gtk::Button,
    moonlight: gtk::Button,
    windows: gtk::Button,
}

impl State {
    fn new() -> Self {
        let moon = Moon::new(18);
        let label = gtk::Label::new(None);
        let content = gtk::Box::builder().spacing(8).build();
        content.append(&moon.area);
        content.append(&label);
        let row = |label: &str, action: &str| {
            let text = gtk::Label::builder().label(label).xalign(0.0).build();
            gtk::Button::builder().child(&text).action_name(action).css_classes(["flat"]).build()
        };
        let title = gtk::Label::builder().xalign(0.0).css_classes(["heading"]).build();
        let about = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(32).css_classes(["dim-label", "caption"]).build();
        let state = Self {
            start: row("Start", "win.start"),
            stop: row("Shut Down", "win.stop"),
            force: row("Cut the Power…", "win.force"),
            desktop: row("Open the Windows Desktop", "win.desktop"),
            moonlight: row("Play in Moonlight", "win.moonlight"),
            windows: row("Show Open Programs", "win.windows"),
            button: gtk::MenuButton::builder().child(&content).build(),
            moon,
            label,
            title,
            about,
        };
        let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).width_request(250).build();
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .margin_start(10)
            .margin_end(10)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        text.append(&state.title);
        text.append(&state.about);
        list.append(&text);
        let popover = gtk::Popover::builder().child(&list).build();
        for button in [&state.start, &state.desktop, &state.moonlight, &state.windows, &state.stop, &state.force] {
            button.connect_clicked(glib::clone!(
                #[weak]
                popover,
                move |_| popover.popdown()
            ));
            list.append(button);
        }
        state.button.set_popover(Some(&popover));
        state
    }

    fn show(&self, vm: &Vm) {
        let (label, title) = match vm.power.as_str() {
            "running" => ("On", "Windows is running"),
            "starting" => ("Starting", "Windows is starting"),
            "stopping" => ("Stopping", "Windows is shutting down"),
            "paused" => ("Paused", "Windows is paused"),
            _ => ("Off", "Windows is off"),
        };
        self.moon.show(&vm.power);
        self.label.set_label(label);
        self.button.set_tooltip_text(Some(title));
        self.button.update_property(&[gtk::accessible::Property::Label(title)]);
        self.title.set_label(title);
        let shown = match vm.session.as_deref() {
            Some("windows") => "\nPrograms open in their own windows.",
            Some("desktop" | "play") => "\nThe Windows desktop is open.",
            Some("window") => "\nWindows is open in its own window.",
            Some("stream") => "\nWindows is open in Moonlight.",
            _ => "",
        };
        let memory = match vm.memory_used {
            Some(used) => format!("{:.0} of {} GB memory in use", used as f64 / f64::from(1 << 30), vm.memory),
            None => format!("{} GB memory", vm.memory),
        };
        self.about.set_label(&format!("{memory}, {} CPUs, {:.0} GB of disk used{shown}", vm.cpus, vm.disk_used as f64 / 1e9));
        let on = vm.power == "running";
        self.start.set_visible(matches!(vm.power.as_str(), "off" | "paused"));
        self.stop.set_visible(on || vm.power == "starting" || vm.power == "paused");
        // Only for a Windows that hangs.
        self.force.set_visible(matches!(vm.power.as_str(), "starting" | "stopping"));
        self.windows.set_visible(on && vm.session.as_deref() != Some("windows"));
        self.desktop.set_visible(vm.power != "stopping");
        self.moonlight.set_visible(vm.power != "stopping" && vm.session.as_deref() != Some("stream"));
    }
}

pub fn open(app: &adw::Application) {
    let ui = Rc::new_cyclic(|weak: &std::rc::Weak<Ui>| {
        let state = State::new();
        let library = Library::new(glib::clone!(
            #[strong]
            weak,
            move |id| {
                if let Some(ui) = weak.upgrade() {
                    ui.open_app(id, &[]);
                }
            }
        ));
        let menu = gio::Menu::new();
        let (first, second) = (gio::Menu::new(), gio::Menu::new());
        first.append(Some("_Add a Program…"), Some("win.add"));
        first.append(Some("_Look for New Programs"), Some("win.refresh"));
        first.append(Some("Install _Steam…"), Some("win.steam"));
        second.append(Some("_Settings"), Some("win.settings"));
        second.append(Some("_Keyboard Shortcuts"), Some("win.keys"));
        second.append(Some("A_bout Selene"), Some("win.about"));
        menu.append_section(None, &first);
        menu.append_section(None, &second);

        let header = adw::HeaderBar::new();
        header.pack_start(&state.button);
        header.pack_end(&gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).primary(true).tooltip_text("Menu").build());
        header.set_title_widget(Some(&adw::Clamp::builder().maximum_size(420).child(&library.search).build()));
        let banner = adw::Banner::new("");
        let activities = gtk::Box::builder().orientation(gtk::Orientation::Vertical).visible(false).css_classes(["activities"]).build();
        let view = adw::ToolbarView::builder().content(&library.page).build();
        view.add_top_bar(&header);
        view.add_top_bar(&banner);
        view.add_bottom_bar(&activities);

        let setup = setup::Setup::new(weak.clone());
        let pages = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
        let waiting = adw::ToolbarView::builder().content(&spinner(32)).build();
        waiting.add_top_bar(&adw::HeaderBar::new());
        pages.add_named(&waiting, Some("waiting"));
        pages.add_named(&view, Some("library"));
        pages.add_named(&setup.view, Some("setup"));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&pages));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Selene")
            .icon_name(crate::APP_ID)
            .default_width(940)
            .default_height(680)
            .width_request(360)
            .height_request(420)
            .content(&toasts)
            .build();
        let narrow =
            adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 560.0, adw::LengthUnit::Sp));
        narrow.add_setter(&state.label, "visible", Some(&false.to_value()));
        window.add_breakpoint(narrow);
        Ui {
            window,
            selene: Selene::new(),
            vm: RefCell::default(),
            seen: Cell::new(false),
            pages,
            toasts,
            library,
            banner,
            activities,
            state,
            store: Store::load(),
            apps: RefCell::default(),
            apps_known: Cell::new(false),
            opening: RefCell::default(),
            refreshing: Cell::new(false),
            lost: Cell::new(false),
            changing: Cell::new(0),
            cut: Cell::new(false),
            setup,
        }
    });
    ui.add_actions();
    ui.banner.connect_button_clicked(glib::clone!(
        #[weak]
        ui,
        move |_| {
            let action = if ui.lost.get() { "win.windows" } else { "win.start" };
            let _ = WidgetExt::activate_action(&ui.window, action, None);
        }
    ));
    // Typing anywhere searches.
    ui.library.search.set_key_capture_widget(Some(&ui.window));
    // Give it the keyboard then, so that Enter opens the result.
    ui.library.search.connect_search_started(|search| {
        search.grab_focus();
        search.set_position(-1); // taking the focus selects the text, and the next letter would replace it
    });
    ui.window.connect_close_request(glib::clone!(
        #[strong]
        ui,
        move |_| ui.setup.may_close(&ui)
    ));
    ui.window.present();
    ui.watch();
}

/// What ended when a command stops long after it had worked.
fn ended(arguments: &[&str]) -> &'static str {
    if arguments.iter().any(|argument| matches!(*argument, "stream" | "--moonlight")) {
        "The Moonlight stream ended"
    } else {
        "The connection to Windows ended"
    }
}

impl Ui {
    fn add_actions(self: &Rc<Self>) {
        let plain = |name: &str, run: fn(&Rc<Ui>)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |_, _| run(&ui)
            ));
            self.window.add_action(&action);
        };
        plain("start", |ui| ui.command("Starting Windows", "Windows didn't start", &["start"]));
        plain("stop", |ui| {
            let ui = ui.clone();
            glib::spawn_future_local(async move { ui.shut_down().await });
        });
        plain("restart", Ui::restart);
        plain("force", Ui::ask_to_cut_power);
        plain("desktop", |ui| {
            let arguments: &[&str] = if ui.full_screen() { &["connect", "--full-screen"] } else { &["connect"] };
            ui.command("Opening the Windows desktop", "The desktop didn't open", arguments);
        });
        plain("captured", Ui::open_captured);
        plain("check", Ui::check);
        plain("folder", Ui::open_folder);
        plain("drivers", |ui| {
            glib::spawn_future_local(settings::update_drivers(ui.clone()));
        });
        plain("delete", |ui| {
            glib::spawn_future_local(settings::delete_vm(ui.clone()));
        });
        plain("choose-vm", |ui| {
            glib::spawn_future_local(settings::choose_vm(ui.clone()));
        });
        plain("iso", |ui| ui.setup.continue_with_iso());
        plain("moonlight", |ui| ui.command("Opening Windows in Moonlight", "Moonlight didn't open", &["stream"]));
        plain("windows", |ui| ui.command("Showing open programs", "The programs can't be shown", &["windows"]));
        plain("refresh", |ui| ui.refresh_apps(true));
        plain("add", add::open);
        plain("steam", Ui::install_steam);
        plain("settings", settings::open);
        plain("search", |ui| {
            ui.library.search.grab_focus();
        });
        plain("keys", Ui::show_keys);
        plain("about", |ui| {
            let about = adw::AboutDialog::builder()
                .application_name("Selene")
                .application_icon(crate::APP_ID)
                .version(env!("CARGO_PKG_VERSION"))
                .developer_name("The Selene contributors")
                .comments("Opens Windows programs from your virtual machine on your Linux desktop.")
                .website("https://github.com/alimohammed1624/selene")
                .issue_url("https://github.com/alimohammed1624/selene/issues")
                .license_type(gtk::License::MitX11)
                .build();
            let licences = glib::markup_escape_text(include_str!("../LICENSES.txt"));
            about.add_legal_section("Rust libraries in this program", None, gtk::License::Custom, Some(&licences));
            about.present(Some(&ui.window));
        });
        let with_app = |name: &str, run: fn(&Rc<Ui>, &str)| {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            action.connect_activate(glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |_, id| {
                    if let Some(id) = id.and_then(|id| id.str()) {
                        run(&ui, id);
                    }
                }
            ));
            self.window.add_action(&action);
        };
        with_app("open", |ui, id| ui.open_app(id, &[]));
        with_app("open-in-moonlight", |ui, id| ui.open_app(id, &["--moonlight"]));
        with_app("play", |ui, id| ui.open_with(id, &["--play"]));
        with_app("pin", |ui, id| {
            ui.store.change(&ui.dir(), |memory| memory.toggle_pin(id));
            ui.draw_apps();
        });
        with_app("gpu-on", Ui::use_gpu);
        with_app("gpu-off", Ui::stop_gpu);
        with_app("guide", Ui::guide);
        with_app("forget", |ui, id| ui.change_apps("Removing the program", "The program is still on the list", &["forget", id]));
    }

    pub fn dir(&self) -> String {
        self.vm.borrow().dir.clone()
    }

    pub fn app(&self, id: &str) -> Option<App> {
        self.apps.borrow().iter().find(|app| app.id == id).cloned()
    }

    pub fn toast(&self, text: &str) {
        self.show_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }

    pub fn show_toast(&self, toast: adw::Toast) {
        self.toasts.add_toast(toast);
    }

    fn full_screen(&self) -> bool {
        self.store.get(&self.dir()).full_screen
    }

    // --- State -------------------------------------------------------------

    fn watch(self: &Rc<Self>) {
        let ui = self.clone();
        glib::spawn_future_local(async move {
            loop {
                let shown = ui.clone();
                let ended = ui.selene.watch(move |vm| shown.changed(vm)).await;
                if let (Err(failure), false) = (ended, ui.seen.get()) {
                    ui.seen.set(true);
                    ui.explain("Selene can't start", &failure).await;
                }
                glib::timeout_future(Duration::from_secs(2)).await;
            }
        });
    }

    /// Takes a new state of the VM.
    fn changed(self: &Rc<Self>, vm: Vm) {
        let old = self.vm.replace(vm.clone());
        let first = !self.seen.replace(true);
        let moved = first || old.dir != vm.dir || old.stage != vm.stage;
        if self.setup.busy() {
            return; // the setup page shows its own progress
        }
        if !vm.ready() {
            if moved {
                self.pages.set_visible_child_name("setup");
                self.setup.begin(&vm);
            }
            return;
        }
        self.state.show(&vm);
        self.pages.set_visible_child_name("library");
        if moved {
            self.apps_known.set(false);
            self.load_apps();
        }
        let was = |power: &str| old.power == power;
        // Windows that vanish on their own can be brought back.
        let lost = old.session.as_deref() == Some("windows") && vm.session.is_none() && !vm.signed_out && vm.power == "running" && was("running");
        if lost && self.changing.get() == 0 {
            self.lost.set(true);
        } else if vm.session.is_some() || vm.power != "running" {
            self.lost.set(false);
        }
        if vm.power == "running" && (first || !was("running")) {
            self.refresh_apps(false);
        }
        let (title, button) = match (vm.power.as_str(), self.lost.get()) {
            ("paused", _) => ("Windows is paused because the drive with its disk is full. Free some space first.", "Continue"),
            (_, true) => ("The windows of your open programs were closed. The programs are still running.", "Show Them"),
            _ => ("", ""),
        };
        self.banner.set_title(title);
        self.banner.set_button_label(Some(button));
        self.banner.set_revealed(!title.is_empty());
    }

    // --- Programs ------------------------------------------------------------

    fn draw_apps(&self) {
        self.library.update(self.apps.borrow().clone(), self.store.get(&self.dir()), self.apps_known.get(), self.refreshing.get());
    }

    /// Takes the answer of `selene apps`.
    fn take_apps(&self, answer: &serde_json::Value) {
        self.apps.replace(Vec::deserialize(&answer["apps"]).unwrap_or_default());
        self.apps_known.set(answer["known"].as_bool().unwrap_or(false));
        self.draw_apps();
    }

    /// Shows the programs of the last look into Windows.
    pub fn load_apps(self: &Rc<Self>) {
        let (ui, dir) = (self.clone(), self.dir());
        glib::spawn_future_local(async move {
            match ui.selene.run(&["apps", &format!("--dir={dir}")], |_| ()).await {
                Ok(answer) if ui.dir() == dir => ui.take_apps(&answer),
                Ok(_) => (), // another VM was chosen meanwhile
                Err(failure) => ui.explain("The programs can't be listed", &failure).await,
            }
        });
    }

    /// Asks Windows for its programs. `asked` is false if this happens by itself.
    fn refresh_apps(self: &Rc<Self>, asked: bool) {
        if self.refreshing.replace(true) {
            return;
        }
        self.draw_apps();
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let (before, dir) = (ui.apps.borrow().len(), ui.dir());
            let place = format!("--dir={dir}");
            let arguments = ["apps", "--refresh", &place];
            let answer = if asked { ui.act("Looking for programs", &arguments).await } else { ui.selene.run(&arguments, |_| ()).await };
            ui.refreshing.set(false);
            match answer {
                Ok(_) if ui.dir() != dir => {
                    // Another VM was chosen meanwhile. Asking one that is off would start it.
                    if ui.vm.borrow().power == "running" {
                        ui.refresh_apps(false);
                    } else {
                        ui.draw_apps();
                    }
                }
                Ok(answer) => {
                    ui.take_apps(&answer);
                    let found = ui.apps.borrow().len();
                    if asked {
                        ui.toast(&match found.saturating_sub(before) {
                            0 => "The list is up to date".to_owned(),
                            1 => "Found 1 new program".to_owned(),
                            new => format!("Found {new} programs"),
                        });
                    }
                }
                Err(failure) => {
                    ui.draw_apps();
                    if asked {
                        ui.explain("The programs can't be listed", &failure).await;
                    }
                }
            }
        });
    }

    fn open_app(self: &Rc<Self>, id: &str, options: &'static [&'static str]) {
        let Some(app) = self.app(id) else { return };
        if !app.is_game() || app.prepared == Some(true) {
            return self.open_with(id, options);
        }
        let as_is = [options, &["--as-is"]].concat();
        if self.store.get(&self.dir()).as_is.contains(&app.id) {
            return self.open_with(id, &as_is);
        }
        let dialog = adw::AlertDialog::new(
            Some(&format!("Prepare {} for your GPU?", app.name)),
            Some(
                "Selene puts DXVK and vkd3d-proton beside the game's program, so that DirectX draws with your graphics card. This is needed once. You can undo it in the game's menu.",
            ),
        );
        dialog.add_responses(&[("cancel", "Cancel"), ("as-is", "Open Without"), ("prepare", "Prepare and Open")]);
        dialog.set_response_appearance("prepare", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("prepare"));
        dialog.set_close_response("cancel");
        let ui = self.clone();
        glib::spawn_future_local(async move {
            match dialog.choose_future(Some(&ui.window)).await.as_str() {
                "prepare" => ui.open_with(&app.id, options),
                "as-is" => {
                    ui.store.change(&ui.dir(), |memory| memory.as_is.push(app.id.clone()));
                    ui.open_with(&app.id, &as_is);
                }
                _ => (),
            }
        });
    }

    fn open_with(self: &Rc<Self>, id: &str, options: &[&str]) {
        let Some(app) = self.app(id) else { return };
        if !self.opening.borrow_mut().insert(app.id.clone()) {
            return;
        }
        let options: Vec<String> = options.iter().map(|&option| option.to_owned()).collect();
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let title = format!("Opening {}", app.name);
            let mut arguments = vec!["open", app.id.as_str()];
            arguments.extend(options.iter().map(String::as_str));
            if ui.full_screen() && !arguments.contains(&"--moonlight") {
                arguments.push("--full-screen");
            }
            let answer = ui.act_with(&title, &arguments, |event| {
                if let Event::Result(answer) = event {
                    ui.opening.borrow_mut().remove(&app.id);
                    if answer["cancelled"] == true {
                        return ui.toast(&format!("Windows was told not to open {}", app.name));
                    }
                    ui.store.change(&ui.dir(), |memory| memory.opened(&app.id));
                    ui.library.search.set_text("");
                    // A game was perhaps prepared just now.
                    ui.load_apps();
                    if gpu::is_on(&app) || app.is_game() && !options.iter().any(|option| option == "--as-is") {
                        ui.look_at_gpu(&app);
                    }
                    if answer["window"].is_null() && !app.is_game() {
                        ui.toast(&format!("{} has not shown a window yet", app.name));
                    } else if matches!(answer["where"].as_str(), Some("desktop" | "play" | "stream" | "window")) && !app.is_game() {
                        ui.toast(&format!("{} is open on the Windows desktop", app.name));
                    }
                }
            });
            let answer = answer.await;
            ui.opening.borrow_mut().remove(&app.id);
            let Err(failure) = answer else { return };
            if failure.is("several-programs") {
                ui.choose_program(&app, &failure.programs, Some(options)).await;
            } else {
                let title = if failure.late { ended(&arguments).to_owned() } else { format!("{} didn't open", app.name) };
                ui.explain(&title, &failure).await;
            }
        });
    }

    /// Some games come with several programs. Only the user knows which one draws.
    /// `then_open` has the options to open it with afterwards, if that was asked for.
    async fn choose_program(self: &Rc<Self>, app: &App, programs: &[String], then_open: Option<Vec<String>>) {
        let dialog = adw::AlertDialog::new(
            Some("Which program is the game?"),
            Some(&format!("{} has several programs. Choose the one that shows the game itself, not its launcher.", app.name)),
        );
        let group = adw::PreferencesGroup::new();
        let chosen = Rc::new(RefCell::new(programs.first().cloned().unwrap_or_default()));
        let mut first: Option<gtk::CheckButton> = None;
        for program in programs {
            let check = gtk::CheckButton::builder().active(first.is_none()).build();
            check.set_group(first.as_ref());
            check.connect_toggled(glib::clone!(
                #[strong]
                program,
                #[strong]
                chosen,
                move |check| {
                    if check.is_active() {
                        chosen.replace(program.clone());
                    }
                }
            ));
            let short = program.strip_prefix(&app.target).unwrap_or(program).trim_start_matches('\\');
            let row = adw::ActionRow::builder().title(glib::markup_escape_text(short)).activatable_widget(&check).build();
            row.add_prefix(&check);
            group.add(&row);
            first.get_or_insert(check);
        }
        dialog.set_extra_child(Some(&group));
        dialog.add_responses(&[("cancel", "Cancel"), ("prepare", if then_open.is_some() { "Prepare and Open" } else { "Prepare" })]);
        dialog.set_response_appearance("prepare", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        if dialog.choose_future(Some(&self.window)).await == "prepare" {
            let program = chosen.borrow().clone();
            self.prepare(app, &program, then_open);
        }
    }

    /// Adds the DirectX layers. `path` is the game's ID or one of its programs.
    pub fn prepare(self: &Rc<Self>, app: &App, path: &str, then_open: Option<Vec<String>>) {
        let (ui, app, path) = (self.clone(), app.clone(), path.to_owned());
        glib::spawn_future_local(async move {
            match ui.act(&format!("Preparing {}", app.name), &["game", &path]).await {
                Ok(_) => {
                    ui.store.change(&ui.dir(), |memory| memory.as_is.retain(|old| *old != app.id));
                    ui.load_apps();
                    match then_open {
                        Some(options) => ui.open_with(&app.id, &options.iter().map(String::as_str).collect::<Vec<_>>()),
                        None => ui.toast(&format!("{} is set up for your GPU", app.name)),
                    }
                }
                Err(failure) if failure.is("several-programs") => ui.choose_program(&app, &failure.programs, then_open).await,
                Err(failure) => ui.explain(&format!("{} can't be prepared", app.name), &failure).await,
            }
        });
    }

    fn change_apps(self: &Rc<Self>, title: &'static str, failed: &'static str, arguments: &[&str]) {
        let arguments: Vec<String> = arguments.iter().map(|&argument| argument.to_owned()).collect();
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
            match ui.act(title, &arguments).await {
                Ok(_) => ui.load_apps(),
                Err(failure) => ui.explain(failed, &failure).await,
            }
        });
    }

    /// A program was added. Show where it went, and let the user open it.
    pub fn added(&self, id: &str) {
        let toast = adw::Toast::builder().title("Added to the list").button_label("Open").action_name("win.open");
        self.show_toast(toast.action_target(&id.to_variant()).build());
    }

    fn install_steam(self: &Rc<Self>) {
        let dialog = adw::AlertDialog::new(
            Some("Install Steam in Windows?"),
            Some("Selene downloads it from Valve. This takes about 5 minutes. You then sign in on the Windows desktop."),
        );
        dialog.add_responses(&[("cancel", "Cancel"), ("install", "Install")]);
        dialog.set_response_appearance("install", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        let ui = self.clone();
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&ui.window)).await != "install" {
                return;
            }
            match ui.act("Installing Steam", &["install-steam"]).await {
                Ok(_) => {
                    ui.toast("Steam is installed. Open it to sign in");
                    ui.refresh_apps(false);
                }
                Err(failure) => ui.explain("Steam wasn't installed", &failure).await,
            }
        });
    }

    // --- Commands ------------------------------------------------------------

    fn command(self: &Rc<Self>, title: &'static str, failed: &'static str, arguments: &[&'static str]) {
        let (ui, arguments) = (self.clone(), arguments.to_vec());
        glib::spawn_future_local(async move {
            if let Err(failure) = ui.act(title, &arguments).await {
                ui.explain(if failure.late { ended(&arguments) } else { failed }, &failure).await;
            }
        });
    }

    /// Shuts Windows down. False if it is still running afterwards.
    pub async fn shut_down(self: &Rc<Self>) -> bool {
        // The user means the VM they see now, even if another one is chosen meanwhile.
        let (ui, dir) = (self, format!("--dir={}", self.dir()));
        let Err(failure) = ui.act("Shutting Windows down", &["stop", &dir]).await else { return true };
        let open = failure.is("programs-open");
        let text = if open {
            format!(
                "Still open: {}. A program may be asking about unsaved work.\n\nClose them and shut down again, or cut the power and lose what isn't saved.",
                failure.windows.join(", ")
            )
        } else {
            format!("{}\n\nCutting the power loses what isn't saved.", failure.text)
        };
        let dialog = adw::AlertDialog::new(Some("Windows is still running"), Some(&text));
        dialog.add_response("cancel", "Keep Running");
        // Their questions may be on a screen that isn't shown right now.
        let on_desktop = &*failure.place == "desktop";
        let session = ui.vm.borrow().session.clone();
        if open && on_desktop != matches!(session.as_deref(), Some("desktop" | "play" | "stream" | "window")) || open && session.is_none() {
            dialog.add_response("show", "Show Them");
        }
        dialog.add_response("force", "Cut the Power");
        dialog.set_response_appearance("force", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        match dialog.choose_future(Some(&ui.window)).await.as_str() {
            "show" => {
                let _ = WidgetExt::activate_action(&ui.window, if on_desktop { "win.desktop" } else { "win.windows" }, None);
            }
            "force" => return ui.cut_power(&dir).await,
            _ => (),
        }
        false
    }

    async fn cut_power(self: &Rc<Self>, dir: &str) -> bool {
        self.cut.set(true);
        let answer = self.act("Cutting the power", &["stop", "--force", dir]).await;
        if let Err(failure) = &answer {
            self.explain("Windows is still running", failure).await;
        }
        answer.is_ok()
    }

    /// For a Windows that hangs while it starts or shuts down.
    fn ask_to_cut_power(self: &Rc<Self>) {
        let dialog = adw::AlertDialog::new(
            Some("Cut the power?"),
            Some("Windows stops at once, like a computer that is unplugged. What isn't saved is lost. If it is installing updates, wait instead."),
        );
        dialog.add_responses(&[("cancel", "Cancel"), ("force", "Cut the Power")]);
        dialog.set_response_appearance("force", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let (ui, dir) = (self.clone(), format!("--dir={}", self.dir()));
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&ui.window)).await == "force" {
                ui.cut_power(&dir).await;
            }
        });
    }

    fn restart(self: &Rc<Self>) {
        let ui = self.clone();
        glib::spawn_future_local(async move {
            if ui.shut_down().await {
                ui.command("Starting Windows", "Windows didn't start", &["start"]);
            }
        });
    }

    /// Opens the window of `selene play --window`, for games in which the mouse turns the view.
    fn open_captured(self: &Rc<Self>) {
        let off = self.vm.borrow().power == "off";
        let first = if off { "Windows starts in a window of its own." } else { "Windows has to restart for this, and your open programs close." };
        let dialog = adw::AlertDialog::new(
            Some("Open Windows with a captured mouse?"),
            Some(&format!(
                "This is for games in which the mouse turns the view. {first}\n\nCtrl+Alt+G captures the mouse and lets it go. Ctrl+Alt+F switches full screen on and off. Shut Windows down when you are done."
            )),
        );
        dialog.add_responses(&[("cancel", "Cancel"), ("open", if off { "Start Windows" } else { "Restart Windows" })]);
        dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        let ui = self.clone();
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&ui.window)).await != "open" || !off && !ui.shut_down().await {
                return;
            }
            let mut arguments = vec!["play", "--window", "--yes"];
            if ui.full_screen() {
                arguments.push("--full-screen");
            }
            ui.command("Starting Windows in its own window", "The window didn't open", &arguments);
        });
    }

    /// Runs a command and shows its progress at the bottom of the window.
    pub async fn act(&self, title: &str, arguments: &[&str]) -> Result<serde_json::Value, Failure> {
        self.act_with(title, arguments, |_| ()).await
    }

    async fn act_with(&self, title: &str, arguments: &[&str], mut seen: impl FnMut(&Event)) -> Result<serde_json::Value, Failure> {
        let row = gtk::Box::builder().spacing(12).css_classes(["activity"]).build();
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).hexpand(true).build();
        let step =
            gtk::Label::builder().xalign(0.0).visible(false).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["dim-label", "caption"]).build();
        let clock = gtk::Label::builder().visible(false).css_classes(["dim-label", "numeric"]).build();
        text.append(&gtk::Label::builder().label(title).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build());
        text.append(&step);
        row.append(&spinner(20));
        row.append(&text);
        row.append(&clock);
        self.activities.append(&row);
        self.activities.set_visible(true);
        self.announce(title);
        self.changing.set(self.changing.get() + 1);
        if arguments.first() != Some(&"stop") {
            self.cut.set(false);
        }
        // Show the time only if it takes long.
        let begin = glib::monotonic_time();
        let ticking = glib::timeout_add_seconds_local(1, move || {
            let seconds = (glib::monotonic_time() - begin) / 1_000_000;
            clock.set_label(&format!("{}:{:02}", seconds / 60, seconds % 60));
            clock.set_visible(seconds >= 5);
            glib::ControlFlow::Continue
        });
        let gone = Cell::new(false);
        let finish = || {
            if !gone.replace(true) {
                self.activities.remove(&row);
                self.activities.set_visible(self.activities.first_child().is_some());
                self.changing.set(self.changing.get() - 1);
            }
        };
        // Commands count for the VM on show. Right after the name, because a value may follow "--".
        let place = format!("--dir={}", self.dir());
        let mut arguments = arguments.to_vec();
        if !arguments.iter().any(|argument| argument.starts_with("--dir=")) {
            arguments.insert(1, &place);
        }
        let answer = self
            .selene
            .run(&arguments, |event| {
                if let Event::Progress(now) = event {
                    // The first step often says the same as the title.
                    step.set_label(now);
                    step.set_visible(now != title);
                    self.announce(now);
                }
                if matches!(event, Event::Result(_)) {
                    finish(); // a game may stay open for hours after this
                }
                seen(event);
            })
            .await;
        ticking.remove();
        finish();
        answer
    }

    /// Has a screen reader say this.
    pub fn announce(&self, text: &str) {
        self.pages.announce(text, gtk::AccessibleAnnouncementPriority::Medium);
    }

    fn show_keys(self: &Rc<Self>) {
        let group = adw::PreferencesGroup::new();
        for (keys, text) in [
            ("Ctrl+F", "Search. You can also just start typing"),
            ("Enter", "Open the program, or the first search result"),
            ("Menu or Shift+F10", "More actions for a program"),
            ("Ctrl+N", "Add a program"),
            ("Ctrl+R", "Look for new programs"),
            ("Ctrl+Comma", "Settings"),
            ("Ctrl+W", "Close the window"),
        ] {
            let row = adw::ActionRow::builder().title(text).build();
            row.add_suffix(&gtk::Label::builder().label(keys).css_classes(["dim-label"]).build());
            group.add(&row);
        }
        let page = adw::PreferencesPage::new();
        page.add(&group);
        let view = adw::ToolbarView::builder().content(&page).build();
        view.add_top_bar(&adw::HeaderBar::new());
        adw::Dialog::builder().title("Keyboard Shortcuts").content_width(440).content_height(480).child(&view).build().present(Some(&self.window));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_what_ended() {
        assert_eq!(ended(&["stream"]), "The Moonlight stream ended");
        assert_eq!(ended(&["open", "steam:1", "--moonlight"]), "The Moonlight stream ended");
        assert_eq!(ended(&["connect"]), "The connection to Windows ended");
    }
}
