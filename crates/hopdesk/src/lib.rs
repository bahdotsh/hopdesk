//! hopdesk: one keyboard and mouse for all your devices.

pub mod app;
pub mod cli;
mod clips;
pub mod config;
mod files;
mod input;
mod logfile;
mod meet;
mod os;
pub mod phone;
mod speedtest;
pub mod web;

use std::sync::{Mutex, MutexGuard, PoisonError};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
