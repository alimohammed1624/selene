//! Selene's desktop client: opens Windows programs from the VM as windows on the
//! Linux desktop. Everything about the VM itself is done by `setup/selene`.

mod add;
mod backend;
mod gpu;
mod library;
mod moon;
mod problems;
mod settings;
mod setup;
mod store;
mod window;

use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

pub const APP_ID: &str = "io.github.alimohammed1624.Selene";

fn main() -> glib::ExitCode {
    glib::set_application_name("Selene");
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|app| {
        let style = gtk::CssProvider::new();
        style.load_from_string(include_str!("style.css"));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &style, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        for (action, keys) in [
            ("win.add", "<Control>n"),
            ("win.refresh", "<Control>r"),
            ("win.settings", "<Control>comma"),
            ("win.search", "<Control>f"),
            ("win.keys", "<Control>question"),
            ("window.close", "<Control>w"),
            ("app.quit", "<Control>q"),
        ] {
            app.set_accels_for_action(action, &[keys]);
        }
        let quit = gio::ActionEntry::builder("quit")
            .activate(|app: &adw::Application, _, _| {
                // Closing asks first if a setup is running.
                app.windows().iter().for_each(gtk::prelude::GtkWindowExt::close);
            })
            .build();
        app.add_action_entries([quit]);
    });
    app.connect_activate(|app| match app.active_window() {
        Some(window) => bring_back(&window),
        None => window::open(app),
    });
    app.run()
}

/// Shows the window that is open already. Desktops don't let a program that was
/// started in a terminal raise an old window, but they do show a new one in front.
fn bring_back(window: &gtk::Window) {
    window.present();
    glib::timeout_add_local_once(
        Duration::from_millis(250),
        glib::clone!(
            #[weak]
            window,
            move || {
                if !window.is_active() {
                    window.set_visible(false);
                    window.present();
                }
            }
        ),
    );
}
