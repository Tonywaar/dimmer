//! Starting with Windows, by way of the list that the Task Manager shows too.
use crate::reg;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const OWN: &str = r"Software\Dimmer";
const NAME: &str = "Dimmer";
/// Given when Windows starts the program, so that nothing opens then.
pub const QUIET: &str = "--startup";

fn command() -> Option<String> {
    Some(format!("\"{}\" {QUIET}", std::env::current_exe().ok()?.display()))
}
pub fn enabled() -> bool {
    // The Task Manager leaves the entry and marks it with an odd number.
    reg::get_text(RUN, NAME).is_some() && reg::get(APPROVED, NAME).and_then(|b| b.first().copied()).is_none_or(|b| b & 1 == 0)
}
pub fn enable(on: bool) {
    reg::remove(APPROVED, NAME);
    match command().filter(|_| on) {
        Some(c) => drop(reg::set_text(RUN, NAME, &c)),
        None => reg::remove(RUN, NAME),
    }
}
/// On from the very first start, and still right after the program was moved to another folder.
pub fn prepare() {
    if reg::get_u32(OWN, "Known").is_none() {
        enable(true);
        reg::set_u32(OWN, "Known", 1);
    } else if let Some((old, new)) = reg::get_text(RUN, NAME).zip(command()) {
        if old != new {
            reg::set_text(RUN, NAME, &new);
        }
    }
}
