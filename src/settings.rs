//! User settings, persisted between runs.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use crate::scan::EngineChoice;
use crate::scan::ScanOptions;
pub use crate::tree::SizeMode;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub size_mode: SizeMode,
    pub engine: EngineChoice,
    pub mft_for_subfolders: bool,
    /// 0 = automatic.
    pub threads: usize,
    pub include_hidden: bool,
    pub follow_links: bool,
    pub dedup_hardlinks: bool,
    pub excluded: Vec<String>,
    pub low_memory: bool,
    pub show_files: bool,
    pub show_treemap: bool,
    pub show_types: bool,
    pub show_largest: bool,
    pub largest_n: usize,
    pub treemap_depth: u32,
    /// 0 = unlimited.
    pub csv_max_depth: u32,
    pub dark_mode: bool,
    pub last_path: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            size_mode: SizeMode::Alloc,
            engine: EngineChoice::Auto,
            mft_for_subfolders: false,
            threads: 0,
            include_hidden: true,
            follow_links: false,
            dedup_hardlinks: false,
            excluded: Vec::new(),
            low_memory: false,
            show_files: true,
            show_treemap: true,
            show_types: true,
            show_largest: true,
            largest_n: 100,
            treemap_depth: 3,
            csv_max_depth: 0,
            dark_mode: true,
            last_path: String::new(),
        }
    }
}

impl Settings {
    pub fn scan_options(&self, root: &str) -> ScanOptions {
        ScanOptions {
            root: PathBuf::from(root),
            engine: self.engine,
            threads: self.threads,
            include_hidden: self.include_hidden,
            follow_links: self.follow_links,
            dedup_hardlinks: self.dedup_hardlinks,
            excluded: self
                .excluded
                .iter()
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty())
                .collect(),
            low_memory: self.low_memory,
            mft_for_subfolders: self.mft_for_subfolders,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        let s = Settings::default();
        assert_eq!(s.size_mode, SizeMode::Alloc);
        assert_eq!(s.engine, EngineChoice::Auto);
        assert!(!s.mft_for_subfolders);
        assert_eq!(s.threads, 0);
        assert!(s.include_hidden);
        assert!(!s.follow_links);
        assert!(!s.dedup_hardlinks);
        assert!(!s.low_memory);
        assert!(s.show_files);
        assert!(s.show_treemap && s.show_types && s.show_largest);
        assert_eq!(s.largest_n, 100);
        assert_eq!(s.treemap_depth, 3);
        assert_eq!(s.csv_max_depth, 0);
        assert!(s.dark_mode);
    }

    #[test]
    fn scan_options_carry_settings() {
        let s = Settings {
            engine: EngineChoice::Walk,
            threads: 7,
            include_hidden: false,
            follow_links: true,
            dedup_hardlinks: true,
            excluded: vec!["node_modules".into(), "  ".into()],
            low_memory: true,
            mft_for_subfolders: true,
            ..Settings::default()
        };
        let o = s.scan_options("D:\\data");
        assert_eq!(o.root, std::path::PathBuf::from("D:\\data"));
        assert_eq!(o.engine, EngineChoice::Walk);
        assert_eq!(o.threads, 7);
        assert!(!o.include_hidden && o.follow_links && o.dedup_hardlinks);
        assert_eq!(
            o.excluded,
            vec!["node_modules".to_string()],
            "blank entries dropped"
        );
        assert!(o.low_memory && o.mft_for_subfolders);
    }
}
