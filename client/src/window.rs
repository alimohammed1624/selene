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
    backend::{App, Event, Failure, Selene, Vm},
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
    store: Store,
    apps: RefCell<Vec<App>>,
    apps_known: Cell<bool>,
    /// Programs that are being opened, so that a double click opens one.
    opening: RefCell<HashSet<String>>,
    refreshing: Cell<bool>,
    /// The connection to the single windows ended without being asked to.
    lost: Cell<bool>,
    /// Commands of this client that end or replace a session on purpose.
    changing: Cell<u32>,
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
        for button in [&state.start, &state.desktop, &state.moonlight, &state.windows, &state.stop] {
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
        plain("stop", Ui::stop);
        plain("desktop", |ui| ui.command("Opening the Windows desktop", "The desktop didn't open", &["connect"]));
        plain("moonlight", |ui| ui.command("Opening Windows in Moonlight", "Moonlight didn't open", &["stream"]));
        plain("windows", |ui| ui.command("Showing open programs", "The programs can't be shown", &["windows"]));
        plain("refresh", |ui| ui.refresh_apps(true));
        plain("add", Ui::ask_for_program);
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
        with_app("prepare", |ui, id| ui.prepare(id, id, None));
        with_app("undo", Ui::undo);
        with_app("forget", |ui, id| ui.change_apps("Removing the program", "The program is still on the list", &["forget", id]));
    }

    pub fn dir(&self) -> String {
        self.vm.borrow().dir.clone()
    }

    fn app(&self, id: &str) -> Option<App> {
        self.apps.borrow().iter().find(|app| app.id == id).cloned()
    }

    pub fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).build());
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
        let lost = old.session.as_deref() == Some("windows") && vm.session.is_none() && vm.power == "running" && was("running");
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
    fn load_apps(self: &Rc<Self>) {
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
                "Selene puts DXVK and vkd3d-proton beside the game's program, so that DirectX draws with your graphics card. This is needed once. You can undo it from the game's menu.",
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
                    if answer["window"].is_null() && !app.is_game() {
                        ui.toast(&format!("{} has not shown a window yet", app.name));
                    } else if matches!(answer["where"].as_str(), Some("desktop" | "play" | "stream")) && !app.is_game() {
                        ui.toast(&format!("{} is open on the Windows desktop", app.name));
                    }
                }
            });
            let answer = answer.await;
            ui.opening.borrow_mut().remove(&app.id);
            let Err(failure) = answer else { return };
            if failure.is("several-programs") {
                ui.choose_program(&app, &failure.programs).await;
            } else {
                ui.explain(&format!("{} didn't open", app.name), &failure).await;
            }
        });
    }

    /// Some games come with several programs. Only the user knows which one draws.
    async fn choose_program(self: &Rc<Self>, app: &App, programs: &[String]) {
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
        dialog.add_responses(&[("cancel", "Cancel"), ("prepare", "Prepare and Open")]);
        dialog.set_response_appearance("prepare", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        if dialog.choose_future(Some(&self.window)).await == "prepare" {
            let program = chosen.borrow().clone();
            self.prepare(&app.id, &program, Some(&app.id));
        }
    }

    /// Adds the DirectX layers. `path` is the game's ID or one of its programs.
    fn prepare(self: &Rc<Self>, id: &str, path: &str, then_open: Option<&str>) {
        let Some(app) = self.app(id) else { return };
        let (ui, path, then_open) = (self.clone(), path.to_owned(), then_open.map(str::to_owned));
        glib::spawn_future_local(async move {
            match ui.act(&format!("Preparing {}", app.name), &["game", &path]).await {
                Ok(_) => {
                    ui.store.change(&ui.dir(), |memory| memory.as_is.retain(|old| *old != app.id));
                    ui.load_apps();
                    match then_open {
                        Some(id) => ui.open_with(&id, &[]),
                        None => ui.toast(&format!("{} now uses your GPU", app.name)),
                    }
                }
                Err(failure) if failure.is("several-programs") => ui.choose_program(&app, &failure.programs).await,
                Err(failure) => ui.explain(&format!("{} can't be prepared", app.name), &failure).await,
            }
        });
    }

    fn undo(self: &Rc<Self>, id: &str) {
        let Some(app) = self.app(id) else { return };
        let ui = self.clone();
        glib::spawn_future_local(async move {
            match ui.act(&format!("Undoing the preparation of {}", app.name), &["game", &app.id, "--undo"]).await {
                Ok(_) => {
                    ui.load_apps();
                    ui.toast(&format!("The files of {} are as they were", app.name));
                }
                Err(failure) => ui.explain("The preparation can't be undone", &failure).await,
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

    fn ask_for_program(self: &Rc<Self>) {
        if !self.vm.borrow().ready() {
            return;
        }
        let dialog = adw::AlertDialog::new(
            Some("Add a program"),
            Some("Give the program's place in Windows. In Windows' file manager, right-click it and choose \"Copy as path\"."),
        );
        let path = adw::EntryRow::builder().title("Path, like C:\\Tools\\editor.exe").activates_default(true).build();
        let name = adw::EntryRow::builder().title("Name (optional)").activates_default(true).build();
        let game = adw::SwitchRow::builder().title("This is a game").subtitle("Opens with your GPU and gamepad").build();
        let group = adw::PreferencesGroup::new();
        group.add(&path);
        group.add(&name);
        group.add(&game);
        dialog.set_extra_child(Some(&group));
        dialog.add_responses(&[("cancel", "Cancel"), ("add", "Add")]);
        dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("add", false);
        dialog.set_default_response(Some("add"));
        dialog.set_close_response("cancel");
        path.connect_changed(glib::clone!(
            #[weak]
            dialog,
            move |path| dialog.set_response_enabled("add", !path.text().trim().is_empty())
        ));
        dialog.set_focus(Some(&path));
        let ui = self.clone();
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&ui.window)).await != "add" {
                return;
            }
            // Windows puts the path it copies in quotes.
            let (path, name) = (path.text().trim().trim_matches('"').to_owned(), name.text().trim().to_owned());
            let mut arguments = vec!["add"];
            let named = format!("--name={name}");
            if !name.is_empty() {
                arguments.push(&named);
            }
            if game.is_active() {
                arguments.push("--game");
            }
            arguments.extend(["--", &path]);
            match ui.act("Adding the program", &arguments).await {
                Ok(_) => {
                    ui.load_apps();
                    ui.toast("Added");
                }
                Err(failure) => ui.explain("The program wasn't added", &failure).await,
            }
        });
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

    fn command(self: &Rc<Self>, title: &'static str, failed: &'static str, arguments: &'static [&'static str]) {
        let ui = self.clone();
        glib::spawn_future_local(async move {
            if let Err(failure) = ui.act(title, arguments).await {
                ui.explain(failed, &failure).await;
            }
        });
    }

    fn stop(self: &Rc<Self>) {
        // The user means the VM they see now, even if another one is chosen meanwhile.
        let (ui, dir) = (self.clone(), format!("--dir={}", self.dir()));
        glib::spawn_future_local(async move {
            let Err(failure) = ui.act("Shutting Windows down", &["stop", &dir]).await else { return };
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
            let on_desktop = failure.place == "desktop";
            let session = ui.vm.borrow().session.clone();
            if open && on_desktop != matches!(session.as_deref(), Some("desktop" | "play" | "stream")) || open && session.is_none() {
                dialog.add_response("show", "Show Them");
            }
            dialog.add_response("force", "Cut the Power");
            dialog.set_response_appearance("force", adw::ResponseAppearance::Destructive);
            dialog.set_close_response("cancel");
            match dialog.choose_future(Some(&ui.window)).await.as_str() {
                "show" => {
                    let _ = WidgetExt::activate_action(&ui.window, if on_desktop { "win.desktop" } else { "win.windows" }, None);
                }
                "force" => {
                    if let Err(failure) = ui.act("Cutting the power", &["stop", "--force", &dir]).await {
                        ui.explain("Windows is still running", &failure).await;
                    }
                }
                _ => (),
            }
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

    /// Tells the user what went wrong and offers what can help.
    pub async fn explain(self: &Rc<Self>, title: &str, failure: &Failure) {
        let help = match failure.code.as_deref() {
            Some("memory") => Some(("settings", "Open Settings")),
            Some("unknown-app") => Some(("refresh", "Look for New Programs")),
            _ => None,
        };
        let text = match failure.code.as_deref() {
            Some("busy") => "Selene is still busy with something else. Wait until it is done and try again.",
            Some("signed-out") => "Nobody is signed in to Windows. Shut Windows down and start it again, which signs you in.",
            Some("programs-open") => &format!("These programs are still open: {}. Close them and try again.", failure.windows.join(", ")),
            Some("no-direct3d") => "The drivers in this VM came without the parts for DirectX. Update them in the settings and try again.",
            _ => &failure.text,
        };
        let dialog = adw::AlertDialog::new(Some(title), Some(text));
        dialog.add_response("close", "Close");
        dialog.set_close_response("close");
        if let Some((action, label)) = help {
            dialog.add_response(action, label);
            dialog.set_response_appearance(action, adw::ResponseAppearance::Suggested);
        }
        let chosen = dialog.choose_future(Some(&self.window)).await;
        if chosen != "close" {
            let _ = WidgetExt::activate_action(&self.window, &format!("win.{chosen}"), None);
        }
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
