//! The page with all programs: sections of tiles, and search.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};

use crate::{backend::App, gpu, store::Memory};

const ICON: i32 = 56;

pub struct Library {
    pub page: gtk::Stack,
    pub search: gtk::SearchEntry,
    sections: gtk::Box,
    pictures: RefCell<HashMap<String, gdk::Texture>>,
    first: RefCell<Option<App>>,
    shown: RefCell<(Vec<App>, Memory)>,
    /// Whether Windows was ever asked for its programs.
    known: Cell<bool>,
}

impl Library {
    pub fn new(open: impl Fn(&str) + 'static) -> Rc<Self> {
        let search = gtk::SearchEntry::builder().placeholder_text("Search programs and games").hexpand(true).build();
        search.update_property(&[gtk::accessible::Property::Label("Search programs and games")]);
        let sections = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_top(18)
            .margin_bottom(24)
            .margin_start(12)
            .margin_end(12)
            .build();
        let clamp = adw::Clamp::builder().maximum_size(1180).tightening_threshold(900).child(&sections).build();
        let page = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vexpand(true).build();
        page.add_named(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).build(), Some("programs"));
        page.add_named(
            &adw::StatusPage::builder()
                .icon_name("system-search-symbolic")
                .css_classes(["compact"])
                .title("Nothing found")
                .description("Try another name.")
                .build(),
            Some("nothing"),
        );
        let first_look = adw::StatusPage::builder()
            .icon_name(crate::APP_ID)
            .title("Your programs appear here")
            .description("Selene has to start Windows once to see what is installed.")
            .child(&pill("Look for Programs", "win.refresh"))
            .build();
        page.add_named(&first_look, Some("unknown"));
        let waiting = adw::StatusPage::builder().title("Looking for programs").description("This takes a moment the first time.").build();
        waiting.set_child(Some(&spinner(32)));
        page.add_named(&waiting, Some("waiting"));

        let library = Rc::new(Self {
            page,
            search,
            sections,
            pictures: RefCell::default(),
            first: RefCell::default(),
            shown: RefCell::default(),
            known: Cell::new(false),
        });
        library.search.connect_search_changed(glib::clone!(
            #[weak]
            library,
            move |_| library.draw()
        ));
        library.search.connect_activate(glib::clone!(
            #[weak]
            library,
            move |search| {
                library.draw(); // the results follow the text a moment later
                let first = library.first.borrow().as_ref().map(|app| app.id.clone());
                if let (Some(id), false) = (first, search.text().is_empty()) {
                    open(&id);
                }
            }
        ));
        library.search.connect_stop_search(|search| search.set_text(""));
        library
    }

    /// Shows these programs. `known` is false until Windows was asked once, and
    /// `waiting` is true while it is being asked.
    pub fn update(&self, apps: Vec<App>, memory: Memory, known: bool, waiting: bool) {
        let new = (apps, memory);
        let page = if known || !new.0.is_empty() {
            None
        } else if waiting {
            Some("waiting")
        } else {
            Some("unknown")
        };
        self.known.set(page.is_none());
        self.search.set_sensitive(page.is_none());
        if let Some(page) = page {
            self.page.set_visible_child_name(page);
        }
        if self.shown.replace(new.clone()) != new || page.is_none() && self.sections.first_child().is_none() {
            self.draw();
        }
    }

    fn draw(&self) {
        if !self.known.get() {
            return;
        }
        while let Some(child) = self.sections.first_child() {
            self.sections.remove(&child);
        }
        let (apps, memory) = &*self.shown.borrow();
        let wanted = self.search.text();
        let sections = arrange(apps, memory, &wanted);
        self.first.replace(sections.first().and_then(|(_, apps)| apps.first()).map(|&app| app.clone()));
        self.page.set_visible_child_name(if sections.is_empty() { "nothing" } else { "programs" });
        for (title, apps) in sections {
            let heading = gtk::Label::builder().label(title).xalign(0.0).css_classes(["heading", "section-title"]).build();
            heading.set_accessible_role(gtk::AccessibleRole::Heading);
            let tiles = gtk::FlowBox::builder()
                .homogeneous(true)
                .min_children_per_line(2)
                .max_children_per_line(10)
                .selection_mode(gtk::SelectionMode::None)
                .column_spacing(4)
                .row_spacing(4)
                .build();
            tiles.update_property(&[gtk::accessible::Property::Label(title)]);
            for app in apps {
                tiles.append(&self.tile(app, memory.is_pinned(&app.id)));
            }
            tiles.connect_child_activated(|_, tile| {
                let _ = tile.activate_action("win.open", Some(&tile.widget_name().to_variant()));
            });
            // Arrow keys go on in the next section.
            tiles.connect_keynav_failed(|tiles, direction| match direction {
                gtk::DirectionType::Up | gtk::DirectionType::Down => tiles.root().map_or(glib::Propagation::Proceed, |root| {
                    let next = if direction == gtk::DirectionType::Up { gtk::DirectionType::TabBackward } else { gtk::DirectionType::TabForward };
                    if root.child_focus(next) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
                }),
                _ => glib::Propagation::Proceed,
            });
            let section = gtk::Box::new(gtk::Orientation::Vertical, 6);
            section.append(&heading);
            section.append(&tiles);
            self.sections.append(&section);
        }
    }

    fn picture(&self, app: &App) -> gtk::Image {
        let image = match &app.icon {
            Some(path) => {
                let mut pictures = self.pictures.borrow_mut();
                let known = pictures.get(path).cloned().or_else(|| gdk::Texture::from_filename(path).ok());
                known.map(|picture| {
                    pictures.insert(path.clone(), picture.clone());
                    gtk::Image::from_paintable(Some(&picture))
                })
            }
            None => None,
        };
        let image = image
            .unwrap_or_else(|| gtk::Image::from_icon_name(if app.is_game() { "input-gaming-symbolic" } else { "application-x-executable-symbolic" }));
        image.set_pixel_size(ICON);
        image.set_accessible_role(gtk::AccessibleRole::Presentation);
        image
    }

    fn tile(&self, app: &App, pinned: bool) -> gtk::FlowBoxChild {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let picture = gtk::Overlay::builder().child(&self.picture(app)).halign(gtk::Align::Center).build();
        let mark = gpu::mark(app);
        if let Some((text, filled, _)) = mark {
            let sign = gtk::Label::builder().label(text).halign(gtk::Align::End).valign(gtk::Align::End).css_classes(["gpu"]).build();
            if filled {
                sign.add_css_class("used");
            }
            picture.add_overlay(&sign);
        }
        content.append(&picture);
        let name = gtk::Label::builder()
            .label(&app.name)
            .justify(gtk::Justification::Center)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .lines(2)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(11)
            .max_width_chars(11)
            .build();
        content.append(&name);
        let note = (app.is_game() && app.prepared != Some(true)).then_some("Not prepared yet");
        if let Some(note) = note {
            content.append(&gtk::Label::builder().label(note).css_classes(["caption", "dim-label"]).build());
        }
        // FlowBoxChild has no place for data, so its name carries the program's ID.
        let tile = gtk::FlowBoxChild::builder().child(&content).name(&app.id).css_classes(["tile"]).build();
        // The tile cuts off longer names.
        let long = (app.name.chars().count() > 20).then_some(app.name.as_str());
        let meaning = mark.map(|(_, _, meaning)| meaning);
        let tip = [long, meaning].into_iter().flatten().collect::<Vec<_>>().join("\n");
        tile.set_tooltip_text((!tip.is_empty()).then_some(&tip));
        let label = [Some(app.name.as_str()), note, pinned.then_some("pinned")].into_iter().flatten().collect::<Vec<_>>().join(", ");
        tile.update_property(&[gtk::accessible::Property::Label(&label), gtk::accessible::Property::HasPopup(true)]);
        if let Some(meaning) = meaning {
            tile.update_property(&[gtk::accessible::Property::Description(meaning)]);
        }
        add_menu(&tile, menu(app, pinned), switch(&tile, app));
        tile
    }
}

/// Which tiles to show under which title.
fn arrange<'a>(apps: &'a [App], memory: &Memory, wanted: &str) -> Vec<(&'static str, Vec<&'a App>)> {
    let wanted = wanted.trim().to_lowercase();
    if !wanted.is_empty() {
        let mut found: Vec<_> = apps.iter().filter_map(|app| Some((rank(&app.name.to_lowercase(), &wanted)?, app))).collect();
        found.sort_by_key(|(rank, app)| (*rank, app.name.to_lowercase()));
        let found: Vec<_> = found.into_iter().map(|(_, app)| app).collect();
        return if found.is_empty() { vec![] } else { vec![("Results", found)] };
    }
    let by_id = |ids: &[String]| ids.iter().filter_map(|id| apps.iter().find(|app| app.id == *id)).collect::<Vec<_>>();
    let recent = by_id(&memory.recent).into_iter().filter(|app| !memory.is_pinned(&app.id)).take(6).collect();
    let kind = |game: bool| {
        let mut all: Vec<_> = apps.iter().filter(|app| app.is_game() == game).collect();
        all.sort_by_key(|app| app.name.to_lowercase());
        all
    };
    [("Pinned", by_id(&memory.pinned)), ("Recent", recent), ("Games", kind(true)), ("Programs", kind(false))]
        .into_iter()
        .filter(|(_, apps)| !apps.is_empty())
        .collect()
}

/// How well a name fits, lower is better: its beginning, a word in it, or anywhere.
fn rank(name: &str, wanted: &str) -> Option<u8> {
    if name.starts_with(wanted) {
        Some(0)
    } else if name.split(|letter: char| !letter.is_alphanumeric()).any(|word| word.starts_with(wanted)) {
        Some(1)
    } else {
        name.contains(wanted).then_some(2)
    }
}

fn menu(app: &App, pinned: bool) -> gio::Menu {
    let (menu, first, second) = (gio::Menu::new(), gio::Menu::new(), gio::Menu::new());
    let add = |section: &gio::Menu, label: &str, action: &str| {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some(action), Some(&app.id.to_variant()));
        section.append_item(&item);
    };
    add(&first, "Open", "win.open");
    if app.is_game() {
        add(&first, "Play in Moonlight", "win.open-in-moonlight");
    } else {
        add(&first, "Open on the Windows Desktop", "win.play");
    }
    add(&first, if pinned { "Unpin" } else { "Pin" }, "win.pin");
    menu.append_section(None, &first);
    if app.gpu.is_some() {
        second.append(Some("Use Your GPU"), Some("tile.gpu"));
        if app.gpu.as_deref() == Some("replaced") {
            add(&second, "Remove the Added Files", "win.gpu-off");
        }
        menu.append_section(gpu::mark(app).map(|(_, _, meaning)| meaning), &second);
    }
    if app.added {
        let third = gio::Menu::new();
        add(&third, "Remove From List", "win.forget");
        menu.append_section(None, &third);
    }
    menu
}

/// "Use Your GPU" in the menu has a check mark, so it needs an action with a state.
fn switch(tile: &gtk::FlowBoxChild, app: &App) -> gio::SimpleActionGroup {
    let on = gpu::is_on(app);
    let switch = gio::SimpleAction::new_stateful("gpu", None, &on.to_variant());
    let (place, id) = (tile.downgrade(), app.id.to_variant());
    // The mark follows once Windows has done it.
    switch.connect_activate(move |_, _| {
        if let Some(tile) = place.upgrade() {
            let _ = tile.activate_action(if on { "win.gpu-off" } else { "win.gpu-on" }, Some(&id));
        }
    });
    let group = gio::SimpleActionGroup::new();
    group.add_action(&switch);
    group
}

/// Opens the menu with the right mouse button, a long press, the Menu key or Shift+F10.
fn add_menu(tile: &gtk::FlowBoxChild, menu: gio::Menu, actions: gio::SimpleActionGroup) {
    let show = Rc::new(glib::clone!(
        #[weak]
        tile,
        move |at: Option<(f64, f64)>| {
            // Not in the tile: FlowBox and ScrolledWindow move the focus out of a menu
            // inside them, and a Stack hides it from screen readers.
            let Some(parent) = tile.ancestor(adw::ToolbarView::static_type()) else { return };
            let Some(place) = tile.compute_bounds(&parent) else { return };
            let popover = gtk::PopoverMenu::from_model(Some(&menu));
            popover.insert_action_group("tile", Some(&actions));
            popover.set_parent(&parent);
            popover.set_has_arrow(false);
            popover.set_pointing_to(Some(&match at {
                Some((x, y)) => gdk::Rectangle::new(place.x() as i32 + x as i32, place.y() as i32 + y as i32, 1, 1),
                None => gdk::Rectangle::new(place.x() as i32, place.y() as i32, place.width() as i32, place.height() as i32),
            }));
            // The chosen action runs after the menu closed, and needs its parent.
            popover.connect_closed(glib::clone!(
                #[weak]
                tile,
                move |popover| {
                    let popover = popover.clone();
                    glib::idle_add_local_once(move || {
                        let inside = popover.focus_child().is_some();
                        popover.unparent();
                        if inside {
                            tile.grab_focus();
                        }
                    });
                }
            ));
            // GTK adds the lines between the sections a moment later, and wouldn't make room for them.
            glib::idle_add_local_once(move || popover.popup());
        }
    ));
    let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    click.connect_pressed(glib::clone!(
        #[strong]
        show,
        move |_, _, x, y| show(Some((x, y)))
    ));
    tile.add_controller(click);
    let press = gtk::GestureLongPress::builder().touch_only(true).build();
    press.connect_pressed(glib::clone!(
        #[strong]
        show,
        move |_, x, y| show(Some((x, y)))
    ));
    tile.add_controller(press);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, state| {
        if key == gdk::Key::Menu || key == gdk::Key::F10 && state.contains(gdk::ModifierType::SHIFT_MASK) {
            show(None);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    tile.add_controller(keys);
}

pub fn pill(label: &str, action: &str) -> gtk::Button {
    gtk::Button::builder().label(label).action_name(action).halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).build()
}

pub fn spinner(size: i32) -> gtk::Spinner {
    gtk::Spinner::builder().spinning(true).width_request(size).height_request(size).halign(gtk::Align::Center).valign(gtk::Align::Center).build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str, kind: &str) -> App {
        App { id: id.into(), name: name.into(), kind: kind.into(), ..App::default() }
    }

    #[test]
    fn sorts_programs_into_sections() {
        let apps = [app("p", "Paint", "program"), app("n", "Notepad", "store"), app("g", "Game", "game")];
        let memory = Memory { pinned: vec!["p".into(), "gone".into()], recent: vec!["p".into(), "g".into()], ..Memory::default() };
        let sections: Vec<_> = arrange(&apps, &memory, "")
            .into_iter()
            .map(|(title, apps)| (title, apps.iter().map(|app| app.id.as_str()).collect::<String>()))
            .collect();
        assert_eq!(
            sections,
            [("Pinned", "p".into()), ("Recent", "g".into()), ("Games", "g".into()), ("Programs", "np".into())] as [(&str, String); 4]
        );
    }

    #[test]
    fn finds_the_best_match_first() {
        let apps = [
            app("a", "Snipping Tool", "store"),
            app("b", "Character Map", "program"),
            app("c", "Tool Box", "program"),
            app("d", "Toolkit", "program"),
        ];
        let found =
            |text| arrange(&apps, &Memory::default(), text).into_iter().flat_map(|(_, apps)| apps).map(|app| app.id.as_str()).collect::<String>();
        assert_eq!((found(" TOOL "), found("map"), found("apping"), found("zzz")), ("cda".into(), "b".into(), String::new(), String::new()));
    }
}
