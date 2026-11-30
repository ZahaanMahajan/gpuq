use std::path::{Path, PathBuf};

const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "mp3", "flac", "ogg", "m4a", "opus", "aac", "wma", "webm", "mp4", "mkv",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_parent: bool,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct FilePicker {
    pub current_dir: PathBuf,
    pub entries: Vec<PickerEntry>,
    pub selected: usize,
    pub audio_only: bool,
    pub error: Option<String>,
}

impl FilePicker {
    pub fn open(start_dir: PathBuf) -> Self {
        let dir = if start_dir.is_dir() {
            start_dir
        } else {
            start_dir
                .parent()
                .filter(|p| p.is_dir())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."))
        };
        let mut picker = Self {
            current_dir: dir,
            entries: Vec::new(),
            selected: 0,
            audio_only: true,
            error: None,
        };
        picker.reload();
        picker
    }

    pub fn toggle_audio_filter(&mut self) {
        self.audio_only = !self.audio_only;
        self.reload();
    }

    pub fn move_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < self.entries.len() {
            self.selected += 1;
        }
    }

    pub fn go_parent(&mut self) {
        if let Some(parent) = self.current_dir.parent().map(Path::to_path_buf) {
            self.current_dir = parent;
            self.selected = 0;
            self.reload();
        }
    }

    /// Activates the selected item: descends into directories or returns a chosen file path.
    pub fn activate_selected(&mut self) -> Option<PathBuf> {
        let entry = self.entries.get(self.selected)?.clone();
        if entry.is_dir {
            self.current_dir = entry.path;
            self.selected = 0;
            self.reload();
            None
        } else {
            Some(entry.path)
        }
    }

    pub fn reload(&mut self) {
        self.error = None;
        let mut dirs = Vec::new();
        let mut files = Vec::new();

        let read = match std::fs::read_dir(&self.current_dir) {
            Ok(r) => r,
            Err(e) => {
                self.error = Some(format!("cannot read {}: {e}", self.current_dir.display()));
                self.entries.clear();
                if let Some(parent) = self.current_dir.parent() {
                    self.entries.push(PickerEntry {
                        name: "..".into(),
                        path: parent.to_path_buf(),
                        is_dir: true,
                        is_parent: true,
                        size_bytes: None,
                    });
                }
                self.selected = 0;
                return;
            }
        };

        for item in read.flatten() {
            let path = item.path();
            let name = item.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let Ok(meta) = item.metadata() else {
                continue;
            };
            if meta.is_dir() {
                dirs.push(PickerEntry {
                    name,
                    path,
                    is_dir: true,
                    is_parent: false,
                    size_bytes: None,
                });
            } else if meta.is_file() {
                if self.audio_only && !is_audio_file(&path) {
                    continue;
                }
                files.push(PickerEntry {
                    name,
                    path,
                    is_dir: false,
                    is_parent: false,
                    size_bytes: Some(meta.len()),
                });
            }
        }

        dirs.sort_by_key(|e| e.name.to_ascii_lowercase());
        files.sort_by_key(|e| e.name.to_ascii_lowercase());

        let mut entries = Vec::with_capacity(dirs.len() + files.len() + 1);
        if let Some(parent) = self.current_dir.parent() {
            entries.push(PickerEntry {
                name: "..".into(),
                path: parent.to_path_buf(),
                is_dir: true,
                is_parent: true,
                size_bytes: None,
            });
        }
        entries.extend(dirs);
        entries.extend(files);
        self.entries = entries;
        if self.selected >= self.entries.len() {
            self.selected = self.entries.len().saturating_sub(1);
        }
    }
}

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| AUDIO_EXTENSIONS.contains(&ext.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_audio_and_navigates_directories() {
        let root = std::env::temp_dir().join(format!("gpuq-picker-{}", uuid::Uuid::new_v4()));
        let sub = root.join("clips");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join("note.txt"), b"txt").unwrap();
        std::fs::write(root.join("speech.WAV"), b"wav").unwrap();
        std::fs::write(sub.join("talk.mp3"), b"mp3").unwrap();

        let mut picker = FilePicker::open(root.clone());
        let names: Vec<_> = picker.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "clips", "speech.WAV"]);

        picker.toggle_audio_filter();
        let all_names: Vec<_> = picker.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(all_names, vec!["..", "clips", "note.txt", "speech.WAV"]);

        // Select "clips" directory and descend.
        picker.selected = 1;
        assert_eq!(picker.activate_selected(), None);
        assert_eq!(picker.current_dir, sub);
        assert!(picker.entries.iter().any(|e| e.name == "talk.mp3"));

        // Select "talk.mp3" and confirm it returns the path.
        picker.selected = 1;
        assert_eq!(picker.activate_selected(), Some(sub.join("talk.mp3")));

        let _ = std::fs::remove_dir_all(&root);
    }
}
