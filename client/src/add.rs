//! Adding a program: look through the folders of Windows, choose one that is open
//! there, or type its path.

use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gtk::glib;
use serde::Deserialize;

use crate::{
    backend::{Event, Failure},
    library::spinner,
    window::Ui,
};

#[derive(Default, Deserialize)]
#[serde(default)]
struct Found {
    folders: Vec<Entry>,
    programs: Vec<Entry>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct Entry {
    name: String,
    path: String,
    /// What the program says about itself.
    about: String,
}

struct Chooser {
    ui: Rc<Ui>,
    dialog: adw::Dialog,
    view: adw::NavigationView,
}

pub fn open(ui: &Rc<Ui>) {
    if !ui.vm.borrow().ready() {
        return;
    }
    let view = adw::NavigationView::new();
    let dialog = adw::Dialog::builder().title("Add a Program").content_width(480).content_height(560).child(&view).build();
    let chooser = Rc::new(Chooser { ui: ui.clone(), dialog, view });
    // The pages hold weak references, so let the dialog own this until it closes.
    let kept = Cell::new(Some(chooser.clone()));
    chooser.dialog.connect_closed(move |_| drop(kept.take()));
    chooser.view.add(&chooser.start());
    chooser.dialog.present(Some(&ui.window));
}

fn page(title: &str, content: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let bar = adw::ToolbarView::builder().content(content).build();
    bar.add_top_bar(&adw::HeaderBar::new());
    adw::NavigationPage::builder().title(title).child(&bar).build()
}

fn row(title: &str, subtitle: &str, icon: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(title))
        .subtitle(glib::markup_escape_text(subtitle))
        .title_lines(1)
        .subtitle_lines(1)
        .activatable(true)
        .build();
    row.add_prefix(&gtk::Image::builder().icon_name(icon).accessible_role(gtk::AccessibleRole::Presentation).build());
    row.add_suffix(&gtk::Image::builder().icon_name("go-next-symbolic").accessible_role(gtk::AccessibleRole::Presentation).build());
    row
}

impl Chooser {
    fn start(self: &Rc<Self>) -> adw::NavigationPage {
        let content = adw::PreferencesPage::new();
        let other = adw::PreferencesGroup::new();
        let (running, typed) = (
            row("Open Now", "Programs that are open in Windows", "view-list-symbolic"),
            row("Type a Path", "If you know where it is", "document-edit-symbolic"),
        );
        other.add(&running);
        other.add(&typed);
        content.add(&other);
        let places = adw::PreferencesGroup::builder().title("Look in Windows").build();
        content.add(&places);
        self.fill(&places, "", |_| ());
        running.connect_activated(glib::clone!(
            #[weak(rename_to = chooser)]
            self,
            move |_| chooser.push("Open Now", None)
        ));
        typed.connect_activated(glib::clone!(
            #[weak(rename_to = chooser)]
            self,
            move |_| chooser.view.push(&chooser.form(&Entry::default()))
        ));
        page("Add a Program", &content)
    }

    /// Shows a folder, or the open programs if there is none.
    fn push(self: &Rc<Self>, title: &str, folder: Option<&str>) {
        let content = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::builder().description(glib::markup_escape_text(folder.unwrap_or_default())).build();
        content.add(&group);
        let page = page(title, &content);
        self.view.push(&page);
        let page = page.downgrade();
        self.fill(&group, folder.unwrap_or("--running"), move |first| {
            // The keyboard goes on in the new list, unless the user has left it.
            if let (Some(first), Some(_)) = (first, page.upgrade()) {
                first.grab_focus();
            }
        });
    }

    fn fill(self: &Rc<Self>, group: &adw::PreferencesGroup, what: &str, done: impl FnOnce(Option<&adw::ActionRow>) + 'static) {
        let waiting = adw::ActionRow::builder().title("Looking…").build();
        waiting.add_prefix(&spinner(20));
        group.add(&waiting);
        let (chooser, group, what): (Weak<Self>, _, _) = (Rc::downgrade(self), group.clone(), what.to_owned());
        let ui = self.ui.clone();
        glib::spawn_future_local(async move {
            let place = format!("--dir={}", ui.dir());
            let arguments: Vec<&str> = match what.as_str() {
                "" => vec!["browse", &place],
                "--running" => vec!["browse", &place, "--running"],
                folder => vec!["browse", &place, "--", folder],
            };
            // Windows may have to start first, which takes a while.
            let answer = ui.selene.run(&arguments, |event| {
                if let Event::Progress(text) = event {
                    waiting.set_title(&glib::markup_escape_text(text));
                }
            });
            let answer = answer.await;
            group.remove(&waiting);
            let Some(chooser) = chooser.upgrade() else { return };
            match answer.map(|answer| Found::deserialize(&answer).unwrap_or_default()) {
                Ok(found) if found.folders.is_empty() && found.programs.is_empty() => {
                    group.add(&adw::ActionRow::builder().title("No programs here").css_classes(["dim-label"]).build());
                    done(None);
                }
                Ok(found) => {
                    let rows: Vec<_> = chooser.rows(found);
                    rows.iter().for_each(|row| group.add(row));
                    done(rows.first());
                }
                Err(failure) => {
                    group.add(&adw::ActionRow::builder().title(glib::markup_escape_text(&failure.text)).title_selectable(true).build());
                    ui.announce(&failure.text);
                }
            }
        });
    }

    fn rows(self: &Rc<Self>, found: Found) -> Vec<adw::ActionRow> {
        let chooser = Rc::downgrade(self);
        let folders = found.folders.into_iter().map(|entry| {
            let (row, chooser) = (row(&entry.name, "", "folder-symbolic"), chooser.clone());
            row.connect_activated(move |_| {
                if let Some(chooser) = chooser.upgrade() {
                    chooser.push(&entry.name, Some(&entry.path));
                }
            });
            row
        });
        let chooser = Rc::downgrade(self);
        let programs = found.programs.into_iter().map(|entry| {
            let (row, chooser) = (row(&entry.name, &entry.about, "application-x-executable-symbolic"), chooser.clone());
            row.connect_activated(move |_| {
                if let Some(chooser) = chooser.upgrade() {
                    chooser.view.push(&chooser.form(&entry));
                }
            });
            row
        });
        folders.chain(programs).collect()
    }

    /// The last page: what to call it, and whether it is a game.
    fn form(self: &Rc<Self>, entry: &Entry) -> adw::NavigationPage {
        let content = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::new();
        let path = adw::EntryRow::builder().title("Path, like C:\\Tools\\editor.exe").text(&entry.path).build();
        let name = adw::EntryRow::builder().title("Name (optional)").text(&entry.about).build();
        let words = adw::EntryRow::builder().title("Options for the program (optional)").build();
        let game = adw::SwitchRow::builder().title("This is a game").subtitle("Opens with your GPU and gamepad").build();
        if entry.path.is_empty() {
            group.set_description(Some("In Windows' file manager, right-click the program and choose \"Copy as path\"."));
        }
        group.add(&path);
        group.add(&name);
        group.add(&words);
        group.add(&game);
        content.add(&group);
        let result = adw::PreferencesGroup::new();
        let problem = gtk::Label::builder().xalign(0.0).wrap(true).selectable(true).visible(false).css_classes(["card", "notice"]).build();
        let add = gtk::Button::builder().label("Add").halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).build();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 18);
        column.append(&problem);
        column.append(&add);
        result.add(&column);
        content.add(&result);
        add.set_sensitive(!entry.path.is_empty());
        path.connect_changed(glib::clone!(
            #[weak]
            add,
            move |path| add.set_sensitive(!path.text().trim().is_empty())
        ));
        for field in [&path, &name, &words] {
            field.connect_entry_activated(glib::clone!(
                #[weak]
                add,
                move |_| add.emit_clicked()
            ));
        }
        let page = page(if entry.path.is_empty() { "Type a Path" } else { &entry.name }, &content);
        // Start where something is missing.
        let first: gtk::Widget = if entry.path.is_empty() { path.clone().upcast() } else { add.clone().upcast() };
        page.connect_shown(move |_| {
            first.grab_focus();
        });
        let chooser = Rc::downgrade(self);
        add.connect_clicked(move |add| {
            let Some(chooser) = chooser.upgrade() else { return };
            // Windows puts the path it copies in quotes.
            let path = path.text().trim().trim_matches('"').to_owned();
            if path.is_empty() {
                return;
            }
            let arguments = arguments(&path, name.text().trim(), words.text().trim(), game.is_active());
            let (add, problem) = (add.clone(), problem.clone());
            glib::spawn_future_local(async move {
                add.set_sensitive(false);
                problem.set_visible(false);
                let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
                match chooser.ui.act("Adding the program", &arguments).await {
                    Ok(answer) => {
                        chooser.dialog.close();
                        chooser.ui.load_apps();
                        chooser.ui.added(answer["id"].as_str().unwrap_or_default());
                    }
                    // Stay here, so that a wrong path can be corrected.
                    Err(Failure { text, .. }) => {
                        problem.set_label(&text);
                        problem.set_visible(true);
                        chooser.ui.announce(&text);
                        add.set_sensitive(true);
                    }
                }
            });
        });
        page
    }
}

fn arguments(path: &str, name: &str, words: &str, game: bool) -> Vec<String> {
    let mut all = vec!["add".to_owned()];
    if !name.is_empty() {
        all.push(format!("--name={name}"));
    }
    if !words.is_empty() {
        all.push(format!("--arguments={words}"));
    }
    if game {
        all.push("--game".into());
    }
    all.extend(["--".into(), path.into()]);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_on_what_was_filled_in() {
        assert_eq!(arguments("C:\\a.exe", "", "", false), ["add", "--", "C:\\a.exe"]);
        assert_eq!(arguments("C:\\a.exe", "A", "-dx11", true), ["add", "--name=A", "--arguments=-dx11", "--game", "--", "C:\\a.exe"]);
    }
}
