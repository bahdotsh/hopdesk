//! A phone, as the rest of the app sees it: hands without a screen. It is
//! never controlled, so everything another device would do here does nothing.

use std::sync::Arc;

use hopdesk_core::layout::Monitor;
use hopdesk_core::wire::Os;

use crate::{Clipboard, Inject, Platform, Shell};

pub struct Phone {
    os: Os,
    board: Arc<dyn Clipboard>,
}

impl Phone {
    pub fn new(os: Os, board: Arc<dyn Clipboard>) -> Phone {
        Phone { os, board }
    }
}

struct Nothing;

impl Inject for Nothing {
    fn move_to(&mut self, _: i32, _: i32) {}
    fn button(&mut self, _: u8, _: bool) {}
    fn scroll(&mut self, _: i32, _: i32) {}
    fn key(&mut self, _: u16, _: bool, _: bool) {}
    fn text(&mut self, _: &str) {}
}

impl Platform for Phone {
    fn os(&self) -> Os {
        self.os
    }

    fn monitors(&self) -> Vec<Monitor> {
        Vec::new()
    }

    fn permission(&self) -> Option<String> {
        None
    }

    fn ask_permission(&self) {}

    fn blocked(&self) -> Option<String> {
        None
    }

    /// The touch screen reports to the gate by itself.
    fn start_capture(&self) -> Result<(), String> {
        Ok(())
    }

    fn stop_capture(&self) {}
    fn grab(&self) {}
    fn ungrab(&self, _: i32, _: i32) {}

    fn injector(&self) -> Box<dyn Inject> {
        Box::new(Nothing)
    }

    fn typed(&self, _: u16, _: bool) -> String {
        String::new()
    }

    fn front_app(&self) -> String {
        String::new()
    }

    fn clipboard(&self) -> Arc<dyn Clipboard> {
        self.board.clone()
    }

    fn hurry(&self) {}

    /// The phone's own app has the main thread.
    fn run(&self, _: Arc<dyn Shell>) {}
    fn quit(&self) {}
}
