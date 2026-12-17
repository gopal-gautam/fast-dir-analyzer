//! NTFS Master File Table engine (Windows, elevated).

use std::sync::atomic::AtomicBool;

use crossbeam_channel::Sender;

use super::{ScanEvent, ScanOptions};

pub mod record;

/// `Ok` if the MFT engine can serve this scan, else a human-readable reason.
pub fn eligibility(_opts: &ScanOptions) -> Result<(), String> {
    Err("MFT engine not built yet".into())
}

pub fn scan(_opts: &ScanOptions, _tx: &Sender<ScanEvent>, _cancel: &AtomicBool) -> Result<(), String> {
    Err("MFT engine not built yet".into())
}
