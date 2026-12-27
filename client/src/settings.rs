//! The settings dialog.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::{backend::Failure, window::Ui};

const SIZES: [(u32, u32); 5] = [(1280, 720), (1920, 1080), (2560, 1440), (2560, 1600), (3840, 2160)];

pub fn spin(title: &str, subtitle: &str, range: (u32, u32), value: u32) -> adw::SpinRow {
    let adjustment = gtk::Adjustment::new(value.into(), range.0.into(), range.1.into(), 1.0, 4.0, 0.0);
    adw::SpinRow::builder().title(title).subtitle(subtitle).adjustment(&adjustment).build()
}

/// Memory in GB and processors of this computer.
pub fn computer() -> (u32, u32) {
    let memory = std::fs::read_to_string("/proc/meminfo").ok();
    let total = memory.and_then(|text| text.split_whitespace().nth(1)?.parse::<u32>().ok()).unwrap_or(16 << 20);
    (total.div_ceil(1 << 20).max(5), std::thread::available_parallelism().map_or(4, |count| count.get() as u32))
}

pub fn open(ui: &Rc<Ui>) {
    let vm = ui.vm.borrow().clone();
    if !vm.ready() {
        return;
    }
    let (memory, cpus) = computer();
    let size = vm.resolution.first().copied().zip(vm.resolution.get(1).copied()).unwrap_or(SIZES[1]);
    let mut sizes = SIZES.to_vec();
    if !sizes.contains(&size) {
        sizes.push(size);
    }

    let hardware = adw::PreferencesGroup::builder().title("Windows").description("Changes count from the next start of Windows.").build();
    let taken = vm.memory_used.map(|used| format!(". Windows takes {:.1} now, the rest is free for Linux", used as f64 / f64::from(1 << 30)));
    let memory = spin("Memory", &format!("In GB{}", taken.unwrap_or_default()), (4, memory - 1), vm.memory);
    let cpus = spin("Processors", "CPU cores that Windows may use", (2, cpus.min(64)), vm.cpus);
    let names: Vec<String> = sizes.iter().map(|(width, height)| format!("{width} × {height}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let games = adw::PreferencesGroup::builder().title("Desktop and games").build();
    let picture = adw::ComboRow::builder()
        .title("Picture size for games")
        .subtitle("From the next start of Windows")
        .model(&gtk::StringList::new(&names))
        .build();
    picture.set_selected(sizes.iter().position(|entry| *entry == size).unwrap_or(0) as u32);
    hardware.add(&memory);
    hardware.add(&cpus);
    games.add(&picture);
    let full_screen = adw::SwitchRow::builder().title("Open on the whole screen").subtitle("Ctrl+Alt+Enter switches back").build();
    full_screen.set_active(ui.store.get(&vm.dir).full_screen);
    games.add(&full_screen);
    let captured = adw::ActionRow::builder().title("Captured mouse").subtitle("For games in which the mouse turns the view").build();
    let capture = gtk::Button::builder().label("Open…").valign(gtk::Align::Center).build();
    captured.add_suffix(&capture);
    captured.set_activatable_widget(Some(&capture));
    games.add(&captured);

    let graphics = adw::PreferencesGroup::builder().title("Graphics").build();
    let gpu = adw::ActionRow::builder()
        .title("GPU in Windows")
        .subtitle(if vm.power == "running" { "Asking Windows…" } else { "Start Windows to see it" })
        .build();
    gpu.set_subtitle_selectable(true);
    let drivers = adw::ActionRow::builder().title("Drivers").subtitle(format!("Selene {}", vm.version.as_deref().unwrap_or("?"))).build();
    let update = gtk::Button::builder().label("Update…").valign(gtk::Align::Center).build();
    drivers.add_suffix(&update);
    drivers.set_activatable_widget(Some(&update));
    graphics.add(&gpu);
    graphics.add(&drivers);

    let place = adw::PreferencesGroup::builder().title("Virtual machine").build();
    let folder = adw::ActionRow::builder().title("Folder").subtitle(glib::markup_escape_text(&vm.dir)).subtitle_selectable(true).build();
    let change = gtk::Button::builder().label("Change…").valign(gtk::Align::Center).tooltip_text("Use another VM").build();
    let show = gtk::Button::builder().icon_name("folder-open-symbolic").tooltip_text("Open Its Folder").valign(gtk::Align::Center).build();
    show.add_css_class("flat");
    folder.add_suffix(&show);
    folder.add_suffix(&change);
    folder.set_activatable_widget(Some(&change));
    place.add(&folder);
    let check = adw::ActionRow::builder().title("Problems").subtitle("See whether everything that Selene needs works").build();
    let look = gtk::Button::builder().label("Check…").valign(gtk::Align::Center).build();
    check.add_suffix(&look);
    check.set_activatable_widget(Some(&look));
    place.add(&check);
    let gone = adw::ActionRow::builder().title("Delete this VM").subtitle("Windows and every file in it").build();
    let delete = gtk::Button::builder().label("Delete…").valign(gtk::Align::Center).css_classes(["destructive-action"]).build();
    gone.add_suffix(&delete);
    gone.set_activatable_widget(Some(&delete));
    place.add(&gone);

    let page = adw::PreferencesPage::new();
    page.add(&hardware);
    page.add(&games);
    page.add(&graphics);
    page.add(&place);
    let dialog = adw::PreferencesDialog::builder().title("Settings").build();
    dialog.add(&page);

    if vm.power == "running" {
        let place = format!("--dir={}", vm.dir);
        glib::spawn_future_local(glib::clone!(
            #[strong]
            ui,
            async move {
                let answer = ui.selene.run(&["status", "--gpu", &place], |_| ()).await;
                let name = answer.ok().and_then(|answer| answer["gpu"].as_str().map(str::to_owned));
                gpu.set_subtitle(&glib::markup_escape_text(&name.unwrap_or_else(|| "Windows can't use your GPU. Update the drivers.".into())));
            }
        ));
    }
    // Each of these goes on outside this dialog.
    for (button, action) in [(&update, "drivers"), (&change, "choose-vm"), (&show, "folder"), (&capture, "captured"), (&look, "check")] {
        button.connect_clicked(glib::clone!(
            #[strong]
            ui,
            #[weak]
            dialog,
            move |_| {
                dialog.close();
                let _ = WidgetExt::activate_action(&ui.window, &format!("win.{action}"), None);
            }
        ));
    }
    delete.connect_clicked(glib::clone!(
        #[strong]
        ui,
        #[weak]
        dialog,
        move |_| {
            dialog.close();
            let _ = WidgetExt::activate_action(&ui.window, "win.delete", None);
        }
    ));
    full_screen.connect_active_notify(glib::clone!(
        #[strong]
        ui,
        #[strong(rename_to = dir)]
        vm.dir,
        move |switch| ui.store.change(&dir, |memory| memory.full_screen = switch.is_active())
    ));
    // Save once, when the dialog closes, instead of at every click on + or -.
    dialog.connect_closed(glib::clone!(
        #[strong]
        ui,
        move |_| {
            let chosen = sizes.get(picture.selected() as usize).copied().unwrap_or(size);
            let mut arguments = vec!["settings".to_owned(), format!("--dir={}", vm.dir)];
            if memory.value() as u32 != vm.memory {
                arguments.extend(["--memory".into(), (memory.value() as u32).to_string()]);
            }
            if cpus.value() as u32 != vm.cpus {
                arguments.extend(["--cpus".into(), (cpus.value() as u32).to_string()]);
            }
            if chosen != size {
                arguments.extend(["--resolution".into(), format!("{}x{}", chosen.0, chosen.1)]);
            }
            if arguments.len() == 2 {
                return;
            }
            let ui = ui.clone();
            glib::spawn_future_local(async move {
                let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
                match ui.selene.run(&arguments, |_| ()).await {
                    Ok(answer) if answer["restart"] == true => ui.toast("Saved. Shut Windows down and start it again to use it"),
                    Ok(_) => ui.toast("Saved"),
                    Err(failure) => ui.explain("The settings weren't saved", &failure).await,
                }
            });
        }
    ));
    dialog.present(Some(&ui.window));
}

/// Deletes the VM, after naming everything that is lost with it.
pub async fn delete_vm(ui: Rc<Ui>) {
    let place = format!("--dir={}", ui.dir());
    if ui.vm.borrow().power != "off" {
        let dialog = adw::AlertDialog::new(
            Some("Shut Windows down first"),
            Some("A running VM can't be deleted. You are asked again before anything is deleted."),
        );
        dialog.add_responses(&[("cancel", "Cancel"), ("stop", "Shut Down")]);
        dialog.set_close_response("cancel");
        if dialog.choose_future(Some(&ui.window)).await != "stop" || !ui.shut_down().await {
            return;
        }
    }
    let answer = match ui.selene.run(&["remove", "--list", &place], |_| ()).await {
        Ok(answer) => answer,
        Err(failure) => return ui.explain("The VM can't be deleted", &failure).await,
    };
    let dialog = adw::AlertDialog::new(
        Some("Delete this VM for good?"),
        Some(
            "Windows, its programs and games, and every file you saved in it are lost. Nobody can bring them back. Files on Linux stay as they are.",
        ),
    );
    let lost = adw::PreferencesGroup::new();
    let size = |path: &str| answer["files"][path].as_u64().unwrap_or(0) as f64 / 1e9;
    let mut disks = vec![("Windows' disk", std::path::Path::new(&ui.dir()).join("disk.qcow2").display().to_string())];
    disks.extend(answer["games"].as_str().map(|games| ("Disk for games", games.to_owned())));
    for (name, path) in disks {
        let row = adw::ActionRow::builder().title(format!("{name}, {:.1} GB", size(&path))).subtitle(glib::markup_escape_text(&path)).build();
        lost.add(&row);
    }
    let sure = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
    let agree = adw::ActionRow::builder().title("I need nothing from it any more").activatable_widget(&sure).build();
    agree.add_prefix(&sure);
    lost.add(&agree);
    dialog.set_extra_child(Some(&lost));
    dialog.add_responses(&[("cancel", "Keep It"), ("delete", "Delete for Good")]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_response_enabled("delete", false);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    sure.connect_toggled(glib::clone!(
        #[weak]
        dialog,
        move |sure| dialog.set_response_enabled("delete", sure.is_active())
    ));
    if dialog.choose_future(Some(&ui.window)).await != "delete" {
        return;
    }
    let dir = ui.dir();
    match ui.act("Deleting the VM", &["remove", "--yes", &place]).await {
        Ok(_) => {
            ui.store.forget(&dir);
            ui.toast("The VM is deleted");
        }
        Err(failure) => ui.explain("The VM wasn't deleted", &failure).await,
    }
}

pub async fn update_drivers(ui: Rc<Ui>) {
    let dialog = adw::AlertDialog::new(Some("Update the drivers?"), Some("Windows restarts, so save your work first. This takes a few minutes."));
    dialog.add_responses(&[("cancel", "Cancel"), ("update", "Update and Restart")]);
    dialog.set_response_appearance("update", adw::ResponseAppearance::Suggested);
    dialog.set_close_response("cancel");
    if dialog.choose_future(Some(&ui.window)).await != "update" {
        return;
    }
    match ui.act("Updating the drivers", &["update-drivers"]).await {
        Ok(_) => ui.toast("The drivers are up to date"),
        Err(failure) => ui.explain("The drivers weren't updated", &failure).await,
    }
}

/// Lets the user pick the directory of a VM that exists already.
pub async fn choose_vm(ui: Rc<Ui>) {
    let picker = gtk::FileDialog::builder().title("Choose the folder of your VM").accept_label("Use This VM").modal(true).build();
    let current = ui.dir();
    if let Some(parent) = std::path::Path::new(&current).parent().filter(|parent| parent.is_dir()) {
        picker.set_initial_folder(Some(&gio::File::for_path(parent)));
    }
    let Ok(folder) = picker.select_folder_future(Some(&ui.window)).await else { return };
    let Some(path) = folder.path() else { return };
    let answer = match path.to_str() {
        Some(path) => ui.selene.run(&["use", "--", path], |_| ()).await,
        None => Err(Failure { text: "This folder's name can't be read.".into(), ..Failure::default() }),
    };
    if let Err(failure) = answer {
        ui.explain("This folder can't be used", &failure).await;
    }
}
