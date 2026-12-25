//! A small moon that shows how Windows is doing: dark when it is off, full when
//! it runs, and waxing or waning in between.

use std::{cell::Cell, f64::consts::PI, rc::Rc};

use gtk::{glib, prelude::*};

#[derive(Clone)]
pub struct Moon {
    pub area: gtk::DrawingArea,
    /// How much is lit, from 0 to 1.
    lit: Rc<Cell<f64>>,
    moving: Rc<Cell<bool>>,
}

impl Moon {
    pub fn new(size: i32) -> Self {
        let area = gtk::DrawingArea::builder().content_width(size).content_height(size).valign(gtk::Align::Center).build();
        area.set_accessible_role(gtk::AccessibleRole::Presentation);
        let moon = Self { area, lit: Rc::default(), moving: Rc::default() };
        let lit = moon.lit.clone();
        moon.area.set_draw_func(move |area, context, width, height| {
            // Drawing can only fail when the window is going away.
            let _ = draw(context, f64::from(width.min(height)) / 2.0 - 1.0, area.color(), lit.get());
        });
        moon
    }

    /// `power` as setup/selene reports it.
    pub fn show(&self, power: &str) {
        let moving = matches!(power, "starting" | "stopping");
        if !moving {
            self.moving.set(false);
            self.lit.set(if power == "running" {
                1.0
            } else if power == "paused" {
                0.5
            } else {
                0.0
            });
            self.area.queue_draw();
        } else if !self.moving.replace(true) {
            if !self.area.settings().is_gtk_enable_animations() {
                self.lit.set(0.5);
                self.area.queue_draw();
                return;
            }
            let (lit, moving, grows) = (self.lit.clone(), self.moving.clone(), power == "starting");
            let begin = glib::monotonic_time();
            self.area.add_tick_callback(move |area, _| {
                if !moving.get() {
                    return glib::ControlFlow::Break;
                }
                let phase = (glib::monotonic_time() - begin) as f64 / 2.4e6 % 1.0;
                lit.set(if grows { phase } else { 1.0 - phase });
                area.queue_draw();
                glib::ControlFlow::Continue
            });
        }
    }
}

fn draw(context: &gtk::cairo::Context, radius: f64, color: gtk::gdk::RGBA, lit: f64) -> Result<(), gtk::cairo::Error> {
    let rgb = (color.red().into(), color.green().into(), color.blue().into());
    context.translate(radius + 1.0, radius + 1.0);
    context.arc(0.0, 0.0, radius - 0.75, 0.0, 2.0 * PI);
    context.set_source_rgba(rgb.0, rgb.1, rgb.2, 0.45);
    context.set_line_width(1.5);
    context.stroke()?;
    if lit <= 0.0 {
        return Ok(());
    }
    // The right half, and the edge of the shadow: half an ellipse that passes
    // from the right rim through the middle to the left rim.
    context.arc(0.0, 0.0, radius, -PI / 2.0, PI / 2.0);
    let edge = 1.0 - 2.0 * lit;
    context.save()?;
    context.scale(if edge.abs() < 0.01 { 0.01 } else { edge }, 1.0);
    context.arc_negative(0.0, 0.0, radius, PI / 2.0, -PI / 2.0);
    context.restore()?;
    context.close_path();
    context.set_source_rgba(rgb.0, rgb.1, rgb.2, 1.0);
    context.fill()
}
