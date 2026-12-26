//! Programs with your GPU: how each one stands, turning it on and off, and what
//! was measured after the program opened.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::{
    backend::{App, Failure},
    window::Ui,
};

/// Seconds that a program gets to start drawing after it opened.
const PATIENCE: &str = "--wait=25";

/// How the user sees a program that was set up: the mark on its tile, whether that
/// is filled, and what it means. Only a measurement fills it.
pub fn mark(app: &App) -> Option<(&'static str, bool, &'static str)> {
    match app.gpu.as_deref()? {
        "used" => Some(("GPU", true, "Used your GPU when it was last open")),
        "ready" => Some(("GPU", false, "Set up for your GPU, not measured yet")),
        "unused" => Some(("GPU !", false, "Didn't use your GPU when it was last open")),
        "closed" => Some(("GPU !", false, "Closed right after it opened with the files for your GPU")),
        "replaced" => Some(("GPU !", false, "An update replaced the files for your GPU")),
        _ => None,
    }
}

/// Whether the files for the GPU are beside the program.
pub fn is_on(app: &App) -> bool {
    matches!(app.gpu.as_deref(), Some("ready" | "used" | "unused" | "closed"))
}

impl Ui {
    /// "Use Your GPU" in a program's menu. Explains it before the first time.
    pub fn use_gpu(self: &Rc<Self>, id: &str) {
        let Some(app) = self.app(id) else { return };
        let ui = self.clone();
        glib::spawn_future_local(async move {
            if !ui.store.get(&ui.dir()).gpu_explained {
                let dialog = adw::AlertDialog::new(
                    Some(&format!("Let {} use your GPU?", app.name)),
                    Some(
                        "Selene adds files to the program's folder in Windows, so that it draws with your graphics card instead of the processor.\n\nThis works for 64-bit programs that use DirectX 11 or 12. It may not help others. You can undo it in the program's menu.",
                    ),
                );
                dialog.add_responses(&[("cancel", "Cancel"), ("add", "Add the Files")]);
                dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
                dialog.set_default_response(Some("add"));
                dialog.set_close_response("cancel");
                if dialog.choose_future(Some(&ui.window)).await != "add" {
                    return;
                }
                ui.store.change(&ui.dir(), |memory| memory.gpu_explained = true);
            }
            if app.is_game() {
                return ui.prepare(&app, &app.id, None);
            }
            let failure = match ui.set_up(&app, &[]).await {
                Err(failure) if failure.is("no-directx") || failure.is("direct2d") => {
                    let title = if failure.is("direct2d") { "This may not work" } else { "This probably doesn't help" };
                    let dialog = adw::AlertDialog::new(Some(title), Some(&failure.text));
                    dialog.add_responses(&[("close", "Close"), ("anyway", "Add the Files Anyway")]);
                    dialog.set_close_response("close");
                    if dialog.choose_future(Some(&ui.window)).await != "anyway" {
                        return;
                    }
                    ui.set_up(&app, &["--anyway"]).await.err()
                }
                answer => answer.err(),
            };
            if let Some(failure) = failure {
                ui.explain(&format!("{} can't use your GPU", app.name), &failure).await;
            }
        });
    }

    async fn set_up(self: &Rc<Self>, app: &App, options: &[&str]) -> Result<(), Failure> {
        let answer = self.act(&format!("Setting up {} for your GPU", app.name), &[&["gpu", &app.id], options].concat()).await?;
        self.load_apps();
        // Nothing is proven yet, so don't promise more.
        if answer["running"] == true {
            self.toast(&format!("Close {} and open it again to use your GPU", app.name));
        } else {
            let toast = adw::Toast::builder().title(format!("Open {} to see if it uses your GPU", app.name)).use_markup(false).button_label("Open");
            self.show_toast(toast.action_name("win.open").action_target(&app.id.to_variant()).build());
        }
        let others: Vec<&str> = answer["others"].as_array().into_iter().flatten().filter_map(|name| name.as_str()).collect();
        if !others.is_empty() {
            self.toast(&format!("Also set up, in the same folder: {}", others.join(", ")));
        }
        Ok(())
    }

    /// Takes the files out of the program's folder again.
    pub fn stop_gpu(self: &Rc<Self>, id: &str) {
        let Some(app) = self.app(id) else { return };
        let ui = self.clone();
        glib::spawn_future_local(async move {
            match ui.act(&format!("Removing the files from {}", app.name), &["gpu", &app.id, "--undo"]).await {
                Ok(_) => {
                    ui.load_apps();
                    ui.toast(&format!("The folder of {} is as it was", app.name));
                }
                Err(failure) => ui.explain("The files are still there", &failure).await,
            }
        });
    }

    /// Looks whether a program that has just opened uses the GPU. Tells the user when
    /// that is news, and only what Windows measured.
    pub fn look_at_gpu(self: &Rc<Self>, app: &App) {
        let (ui, app) = (self.clone(), app.clone());
        glib::spawn_future_local(async move {
            let place = format!("--dir={}", ui.dir());
            let Ok(answer) = ui.selene.run(&["gpu", &place, &app.id, "--status", PATIENCE], |_| ()).await else { return };
            ui.load_apps();
            let before = app.gpu.as_deref();
            if answer["closed"] == true && before != Some("used") {
                return ui.offer_removal(&app).await;
            }
            if answer["files"] == "replaced" {
                let toast = adw::Toast::builder().title(format!("An update of {} replaced the files for your GPU", app.name));
                let toast = toast.use_markup(false).button_label("Add Again").action_name("win.gpu-on").action_target(&app.id.to_variant());
                ui.show_toast(toast.build());
            } else if answer["used"] == true && before != Some("used") {
                ui.toast(&format!("{} uses your GPU", app.name));
            } else if answer["used"] == false && before != Some("unused") {
                ui.toast(&format!("{} is open, but doesn't use your GPU", app.name));
            }
        });
    }
}

impl Ui {
    /// Some programs don't run with the added files. Offer the way back.
    async fn offer_removal(self: &Rc<Self>, app: &App) {
        let dialog = adw::AlertDialog::new(
            Some(&format!("{} closed right after it opened", app.name)),
            Some("If you didn't close it yourself, the files for your GPU may be the reason. Some programs don't run with them."),
        );
        dialog.add_responses(&[("keep", "Keep the Files"), ("remove", "Remove the Files")]);
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("keep");
        if dialog.choose_future(Some(&self.window)).await == "remove" {
            self.stop_gpu(&app.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_only_what_was_measured_as_used() {
        let app = |gpu: Option<&str>| App { gpu: gpu.map(str::to_owned), ..App::default() };
        assert!(mark(&app(None)).is_none() && mark(&app(Some("off"))).is_none());
        for (state, filled, on) in
            [("used", true, true), ("ready", false, true), ("unused", false, true), ("closed", false, true), ("replaced", false, false)]
        {
            let app = app(Some(state));
            assert_eq!((mark(&app).unwrap().1, is_on(&app)), (filled, on), "{state}");
        }
    }
}
