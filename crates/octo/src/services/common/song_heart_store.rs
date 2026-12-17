//! A person's song hearts on disk, `song-hearts.json`: one record from the star until the chain
//! that fetches the song ended with an answer (it landed, a hold or Lidarr has it, every source
//! failed, or the person took the heart back), so a restart finds each heart still queued or
//! downloading and starts it again. Album hearts have their own file (`album_heart_store`).
//!
//! Numbers are unique per store and never reused, so a chain's end removes only its own record.
//!
//! Lock order: the store's one lock is taken last. Nothing else is locked while it is held, and
//! the store never takes another lock.

use std::path::PathBuf;

use octo_core::common::dotnet::eq_ignore_case;
use octo_core::soulseek::SoulseekRouting;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::services::family::store_file;
use crate::services::soulseek::ExternalIdRegistry;
use crate::services::state_file;

/// The words the store's messages name it by.
const AREA: &str = "Song hearts";

/// One person's heart of one outside song.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct SavedSongHeart {
    /// The record's own number, never reused.
    pub number: u64,
    #[serde(deserialize_with = "state_file::null_as_default")]
    pub user: String,
    #[serde(deserialize_with = "state_file::null_as_default")]
    pub provider: String,
    #[serde(deserialize_with = "state_file::null_as_default")]
    pub external_id: String,
    /// The id the app starred the song by.
    #[serde(deserialize_with = "state_file::null_as_default")]
    pub song_id: String,
    /// Whether the song becomes the person's favorite where it lands. The sign-in that needs is
    /// never saved: a restart makes a new one for the people Octo can sign in for.
    pub favorite: bool,
    /// What the id registry knew of the song when it was hearted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog: Option<SoulseekRouting>,
}

impl SavedSongHeart {
    /// Whether this is `user`'s heart of the song.
    pub fn is(&self, user: &str, provider: &str, external_id: &str) -> bool {
        eq_ignore_case(&self.user, user.trim())
            && eq_ignore_case(&self.provider, provider.trim())
            && self.external_id == external_id
    }
}

/// `song-hearts.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct HeartsFile {
    /// The last number handed out.
    next: u64,
    #[serde(deserialize_with = "state_file::null_as_default")]
    hearts: Vec<SavedSongHeart>,
}

/// The saved song hearts.
pub struct SongHeartStore {
    path: Option<PathBuf>,
    state: Mutex<HeartsFile>,
    /// Held by a write of the file, so writes go out in order.
    saving: Mutex<()>,
}

impl SongHeartStore {
    /// The store kept at `path` (loaded now), or in memory only without one. A file that cannot
    /// be read is kept aside ([`store_file::load_in`]) and the store starts empty.
    pub fn new(path: Option<PathBuf>) -> Self {
        let path = path.filter(|path| !path.as_os_str().to_string_lossy().trim().is_empty());
        let (mut file, _) = store_file::load_in::<HeartsFile>(path.as_deref(), AREA);
        file.hearts
            .retain(|heart| !heart.user.trim().is_empty() && !heart.external_id.is_empty());
        file.next = file
            .hearts
            .iter()
            .map(|heart| heart.number)
            .fold(file.next, u64::max);
        SongHeartStore {
            path,
            state: Mutex::new(file),
            saving: Mutex::new(()),
        }
    }

    /// Every saved heart, oldest first.
    pub fn records(&self) -> Vec<SavedSongHeart> {
        self.state.lock().hearts.clone()
    }

    /// Whether `user` has a saved heart of the song.
    pub fn names(&self, user: &str, provider: &str, external_id: &str) -> bool {
        self.state
            .lock()
            .hearts
            .iter()
            .any(|heart| heart.is(user, provider, external_id))
    }

    /// Saves `heart` under a number of its own and answers it.
    pub fn add(&self, mut heart: SavedSongHeart) -> u64 {
        let number = {
            let mut state = self.state.lock();
            state.next += 1;
            heart.number = state.next;
            heart.user = heart.user.trim().to_string();
            state.hearts.push(heart);
            state.next
        };
        self.save();
        number
    }

    /// Ends the record `number`. Whether it was there.
    pub fn remove(&self, number: u64) -> bool {
        self.remove_where(|heart| heart.number == number) > 0
    }

    /// Ends every record of `user`'s heart of the song. How many were there.
    pub fn remove_person_song(&self, user: &str, provider: &str, external_id: &str) -> usize {
        self.remove_where(|heart| heart.is(user, provider, external_id))
    }

    /// Ends every record of `user`. How many were there.
    pub fn remove_person(&self, user: &str) -> usize {
        self.remove_where(|heart| eq_ignore_case(&heart.user, user.trim()))
    }

    fn remove_where(&self, gone: impl Fn(&SavedSongHeart) -> bool) -> usize {
        let removed = {
            let mut state = self.state.lock();
            let before = state.hearts.len();
            state.hearts.retain(|heart| !gone(heart));
            before - state.hearts.len()
        };
        if removed > 0 {
            self.save();
        }
        removed
    }

    /// Puts the song of every saved heart the registry no longer knows back into `registry`,
    /// under its own id. One it knows is newer than what was saved, and stays as it is.
    pub fn restore_into(&self, registry: &ExternalIdRegistry) {
        for heart in self.records() {
            if let Some(catalog) = heart.catalog
                && registry.lookup(&heart.external_id).is_none()
            {
                registry.restore_as(&heart.external_id, catalog);
            }
        }
    }

    fn save(&self) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        let _ = store_file::try_save_with(Some(path), &self.saving, AREA, || self.state.lock().clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heart(user: &str, id: &str) -> SavedSongHeart {
        SavedSongHeart {
            user: user.into(),
            provider: "soulseek".into(),
            external_id: id.into(),
            song_id: format!("ext-{id}"),
            favorite: true,
            ..Default::default()
        }
    }

    /// Saved hearts come back whole after a restart, leave by person and song whatever the case
    /// of the name, and a number is never handed out twice.
    #[test]
    fn saved_hearts_come_back_and_leave_by_person_and_song() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("song-hearts.json");
        let store = SongHeartStore::new(Some(path.clone()));
        store.add(heart("Brandon", "help"));
        store.add(heart("anna", "help"));
        let last = store.add(heart("anna", "yesterday"));
        assert!(store.remove(last));
        assert!(!store.remove(last));

        let later = SongHeartStore::new(Some(path));
        assert_eq!(later.records().len(), 2);
        assert_eq!(later.records()[0].song_id, "ext-help");
        assert!(later.records()[0].favorite);
        assert!(later.names("BRANDON", "soulseek", "help"));
        assert_eq!(later.remove_person_song("BRANDON", "Soulseek", "help"), 1);
        assert!(!later.names("brandon", "soulseek", "help"));
        assert!(later.add(heart("brandon", "help")) > last);
        assert_eq!(later.remove_person("Anna"), 1);
        assert_eq!(later.records().len(), 1);
    }
}
