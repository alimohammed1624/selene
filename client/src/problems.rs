//! What went wrong, in words, with a button for what can help. And the dialog that
//! looks for problems.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use serde::Deserialize;

use crate::{backend::Failure, library::spinner, window::Ui};

const GUIDE: &str = "https://github.com/alimohammed1624/selene/blob/main/setup/README.md";

/// An action of the window, what it is about, and what its button says.
type Help = (&'static str, Option<&'static str>, &'static str);

const CHECK: Help = ("check", None, "Check for Problems");

/// What the user can do about a failure, by its code.
fn help(code: &str, place: &str) -> Option<Help> {
    Some(match code {
        "memory" => ("settings", None, "Open Settings"),
        "unknown-app" | "gone" => ("refresh", None, "Look for New Programs"),
        "signed-out" | "restart" => ("restart", None, "Restart Windows"),
        "programs-open" => (if place == "desktop" { "desktop" } else { "windows" }, None, "Show Them"),
        "no-direct3d" | "drivers" => ("drivers", None, "Update the Drivers…"),
        "missing" => ("guide", Some("what-you-need"), "Show What's Needed"),
        "no-moonlight" | "missing-part" | "no-encoder" => ("guide", Some("play-in-moonlight"), "Show What's Needed"),
        "stream-lost" => ("moonlight", None, "Open Moonlight Again"),
        "running" => ("stop", None, "Shut Down"),
        "still-on" => ("force", None, "Cut the Power…"),
        "no-vm" => ("choose-vm", None, "Choose a VM…"),
        "disk" => ("folder", None, "Open Its Folder"),
        "old-setup" => ("delete", None, "Delete It…"),
        "iso" => ("iso", None, "Choose the ISO…"),
        "no-answer" | "qemu" | "freerdp" | "helper" => CHECK,
        _ => return None,
    })
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Finding {
    name: String,
    ok: bool,
    text: String,
    code: Option<String>,
}

impl Ui {
    /// Tells the user what went wrong and offers what can help.
    pub async fn explain(self: &Rc<Self>, title: &str, failure: &Failure) {
        let code = failure.code.as_deref().unwrap_or_default();
        if code == "qemu" && self.cut.take() {
            return;
        }
        let text = match code {
            "busy" => "Selene is still busy with something else. Wait until it is done and try again.",
            "signed-out" => "Nobody is signed in to Windows. Restarting it signs you in.",
            "programs-open" => &format!("These programs are still open: {}. Close them and try again.", failure.windows.join(", ")),
            "no-direct3d" => "The drivers in this VM came without the parts for DirectX.",
            _ => &failure.text,
        };
        let dialog = adw::AlertDialog::new(Some(title), Some(text));
        dialog.add_response("close", "Close");
        dialog.set_close_response("close");
        let help = help(code, &failure.place);
        if let Some((_, _, label)) = help {
            dialog.add_response("help", label);
            dialog.set_response_appearance("help", adw::ResponseAppearance::Suggested);
        }
        if let ("help", Some(help)) = (dialog.choose_future(Some(&self.window)).await.as_str(), help) {
            self.help(help);
        }
    }

    fn help(&self, (action, about, _): Help) {
        let _ = WidgetExt::activate_action(&self.window, &format!("win.{action}"), about.map(|about| about.to_variant()).as_ref());
    }

    /// Opens a part of the setup guide in the browser.
    pub fn guide(self: &Rc<Self>, part: &str) {
        let ui = self.clone();
        let launcher = gtk::UriLauncher::new(&format!("{GUIDE}#{part}"));
        glib::spawn_future_local(async move {
            if launcher.launch_future(Some(&ui.window)).await.is_err() {
                ui.toast("No browser could be opened");
            }
        });
    }

    /// Opens the folder of the VM in the file manager.
    pub fn open_folder(self: &Rc<Self>) {
        let ui = self.clone();
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(self.dir())));
        glib::spawn_future_local(async move {
            if launcher.launch_future(Some(&ui.window)).await.is_err() {
                ui.toast("No file manager could be opened");
            }
        });
    }

    /// Looks for everything that can keep Selene from working.
    pub fn check(self: &Rc<Self>) {
        let content = gtk::Stack::new();
        let waiting = adw::StatusPage::builder().title("Looking for problems").description("This takes a few seconds.").child(&spinner(32)).build();
        content.add_named(&waiting, Some("waiting"));
        let page = adw::PreferencesPage::new();
        content.add_named(&page, Some("found"));
        let view = adw::ToolbarView::builder().content(&content).build();
        view.add_top_bar(&adw::HeaderBar::new());
        let dialog = adw::Dialog::builder().title("Check for Problems").content_width(480).content_height(560).child(&view).build();
        dialog.present(Some(&self.window));
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let place = format!("--dir={}", ui.dir());
            let answer = match ui.selene.run(&["check", &place], |_| ()).await {
                Ok(answer) => answer,
                Err(failure) => {
                    dialog.close();
                    return ui.explain("The check stopped", &failure).await;
                }
            };
            let mut found = Vec::<Finding>::deserialize(&answer["checks"]).unwrap_or_default();
            found.sort_by_key(|finding| finding.ok);
            let wrong = found.iter().filter(|finding| !finding.ok).count();
            let title = match wrong {
                0 => "No problems found".to_owned(),
                1 => "1 problem found".to_owned(),
                wrong => format!("{wrong} problems found"),
            };
            let group = adw::PreferencesGroup::builder().title(&title).build();
            if answer["off"] == true {
                group.set_description(Some("Windows is off. Start it to check the rest."));
            }
            for finding in found {
                let row = adw::ActionRow::builder().title(glib::markup_escape_text(&finding.name)).build();
                row.set_subtitle(&glib::markup_escape_text(&finding.text));
                row.set_subtitle_selectable(true);
                let (icon, meaning) = if finding.ok { ("object-select-symbolic", "Works") } else { ("dialog-warning-symbolic", "Problem") };
                let sign = gtk::Image::from_icon_name(icon);
                sign.update_property(&[gtk::accessible::Property::Label(meaning)]);
                row.add_prefix(&sign);
                if let Some(help) = help(finding.code.as_deref().unwrap_or_default(), "").filter(|help| *help != CHECK) {
                    let button = gtk::Button::builder().label(help.2).valign(gtk::Align::Center).build();
                    button.connect_clicked(glib::clone!(
                        #[strong]
                        ui,
                        #[weak]
                        dialog,
                        move |_| {
                            dialog.close();
                            ui.help(help);
                        }
                    ));
                    row.add_suffix(&button);
                }
                group.add(&row);
            }
            page.add(&group);
            content.set_visible_child_name("found");
            ui.announce(&title);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_help_for_common_problems() {
        assert_eq!(help("signed-out", "").map(|help| help.0), Some("restart"));
        assert_eq!(help("programs-open", "desktop").map(|help| help.0), Some("desktop"));
        assert_eq!(help("missing", "").and_then(|help| help.1), Some("what-you-need"));
        assert_eq!(help("old-setup", "").map(|help| help.0), Some("delete"));
        assert_eq!(help("busy", ""), None);
    }

    /// Every code that setup/selene gives is either known here, or explains itself.
    #[test]
    fn knows_every_code() {
        let quiet = [
            "busy",
            "unfinished",
            "no-desktop",
            "no-x11",
            "several",
            "several-programs",
            "windows",
            "direct3d",
            "download",
            "no-server",
            "stream",
            "pairing",
            "moonlight",
            "already-open",
            "no-gpu", // these say all there is to say
            "protected",
            "shared-folder",
            "not-64-bit",
            "no-directx",
            "direct2d",
            "read-only",
            "not-in-place",
            "still-open",
        ];
        let sources = [
            include_str!("../../setup/selene"),
            include_str!("../../setup/moonlight.py"),
            include_str!("../../setup/programs.py"),
            include_str!("../../setup/problems.py"),
        ];
        for line in sources.iter().flat_map(|source| source.lines()).filter(|line| line.contains("Problem(")) {
            // The code comes after the message, which ends with a quote.
            let Some(code) = line.split("\", \"").nth(1).and_then(|rest| rest.split('"').next()) else { continue };
            if code.chars().all(|letter| letter.is_ascii_lowercase() || letter == '-' || letter.is_ascii_digit()) {
                assert!(quiet.contains(&code) || help(code, "").is_some(), "{code} in: {line}");
            }
        }
    }
}
