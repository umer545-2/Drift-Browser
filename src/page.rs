//! A page on screen, whichever engine shows it.

use crate::{platform, servo};
use serde_json::json;
use wry::{
    Rect, WebView,
    dpi::{LogicalPosition, LogicalSize},
};

pub enum Page {
    System(WebView),
    Servo(servo::View),
}

impl Page {
    pub fn system(&self) -> Option<&WebView> {
        match self {
            Page::System(v) => Some(v),
            Page::Servo(_) => None,
        }
    }

    pub fn servo(&self) -> Option<&servo::View> {
        match self {
            Page::System(_) => None,
            Page::Servo(v) => Some(v),
        }
    }

    pub fn load(&self, url: &str) {
        match self {
            Page::System(v) => drop(v.load_url(url)),
            Page::Servo(v) => v.send("load", json!({ "url": url })),
        }
    }

    pub fn run(&self, js: &str) {
        match self {
            Page::System(v) => drop(v.evaluate_script(js)),
            Page::Servo(v) => v.send("eval", json!({ "js": js })),
        }
    }

    /// Runs a script; its answer comes back as JSON text.
    pub fn ask(&self, js: &str, done: impl Fn(String) + Send + 'static) {
        match self {
            Page::System(v) => drop(v.evaluate_script_with_callback(js, done)),
            Page::Servo(v) => v.eval(js, done),
        }
    }

    pub fn back(&self) {
        match self {
            Page::System(v) => drop(v.go_back()),
            Page::Servo(v) => v.send("go", json!({ "by": -1 })),
        }
    }

    pub fn forward(&self) {
        match self {
            Page::System(v) => drop(v.go_forward()),
            Page::Servo(v) => v.send("go", json!({ "by": 1 })),
        }
    }

    pub fn reload(&self) {
        match self {
            Page::System(v) => drop(v.reload()),
            Page::Servo(v) => v.send("reload", json!({})),
        }
    }

    pub fn zoom(&self, to: f64) {
        match self {
            Page::System(v) => drop(v.zoom(to)),
            Page::Servo(v) => v.send("zoom", json!({ "to": to })),
        }
    }

    pub fn focus(&self) {
        match self {
            Page::System(v) => drop(v.focus()),
            Page::Servo(v) => v.focus(),
        }
    }

    pub fn url(&self) -> Option<String> {
        match self {
            Page::System(v) => v.url().ok(),
            Page::Servo(v) => Some(v.url()),
        }
    }

    pub fn show(&self, on: bool) {
        match self {
            Page::System(v) => {
                let _ = v.set_visible(on);
                platform::background(v, !on);
            }
            Page::Servo(v) => v.show(on),
        }
    }

    pub fn dim(&self, corner: f64, on: bool) {
        match self {
            Page::System(v) => platform::dim(v, on),
            Page::Servo(v) => v.look(corner, on),
        }
    }

    pub fn place(&self, (x, y, w, h): (f64, f64, f64, f64), corner: f64, scale: f64) {
        match self {
            Page::System(v) => place(v, (x, y, w, h), corner, scale),
            Page::Servo(v) => v.set_bounds(x, y, w, h),
        }
    }
}

pub fn place(v: &WebView, (x, y, w, h): (f64, f64, f64, f64), corner: f64, scale: f64) {
    let _ = v.set_bounds(Rect { position: LogicalPosition::new(x, y).into(), size: LogicalSize::new(w, h).into() });
    platform::round(v, corner, w, h, scale);
}
