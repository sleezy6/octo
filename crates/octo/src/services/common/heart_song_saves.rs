//! The saved song hearts: each is on disk from its star until its chain ends with an answer, and a
//! restart starts again the ones that had none.

use octo_core::common::dotnet::eq_ignore_case;

use super::*;
use crate::services::common::heart_take_back::names;
use crate::services::common::song_heart_store::{SavedSongHeart, SongHeartStore};

impl HeartAcquisitionCoordinator {
    /// Gives the coordinator the saved song hearts. Once only; a second call changes nothing. The
    /// songs the registry no longer knows go back into it.
    pub fn use_song_hearts(&self, store: Arc<SongHeartStore>) {
        if self.song_hearts.set(store.clone()).is_ok()
            && let Some(registry) = self.extras.id_registry.as_ref()
        {
            store.restore_into(registry);
        }
    }

    /// Saves `user`'s heart of the song as it is starred; its number, for the run its chain holds.
    /// Nothing without saved hearts or a person.
    pub(crate) fn save_song_heart(
        &self,
        provider: &str,
        external_id: &str,
        song_id: &str,
        user: &str,
        favorite: bool,
    ) -> Option<u64> {
        let store = self.song_hearts.get()?;
        if user.trim().is_empty() || external_id.trim().is_empty() {
            return None;
        }
        // Noted as started before anyone can read the record: the star runs its chain itself.
        let mut started = self.song_hearts_started.lock();
        let number = store.add(SavedSongHeart {
            user: user.to_string(),
            provider: provider.to_string(),
            external_id: external_id.to_string(),
            song_id: song_id.to_string(),
            favorite,
            catalog: self.catalog_of(external_id),
            ..Default::default()
        });
        started.insert(number);
        Some(number)
    }

    /// The chain of the saved song heart `saved` ended with `outcome`: the record goes once the
    /// chain had an answer. One that stopped on an error, or while Octo stops, keeps it for the
    /// next start.
    pub(super) fn song_chain_ended(&self, saved: Option<u64>, outcome: &anyhow::Result<TrackOutcome>) {
        let (Some(number), Some(store)) = (saved, self.song_hearts.get()) else {
            return;
        };
        if outcome.is_ok() && !self.tracker().is_some_and(|tracker| tracker.stopping()) {
            store.remove(number);
            self.song_hearts_started.lock().remove(&number);
        }
    }

    /// Whether `user` has a saved heart of the song.
    pub(super) fn has_song_heart(&self, provider: &str, external_id: &str, user: &str) -> bool {
        self.song_hearts
            .get()
            .is_some_and(|store| store.names(user, provider, external_id))
    }

    /// Whether any song heart of `user` is saved, for tests.
    #[cfg(test)]
    pub(crate) fn has_song_heart_named(&self, user: &str) -> bool {
        self.song_hearts.get().is_some_and(|store| {
            store
                .records()
                .iter()
                .any(|heart| eq_ignore_case(&heart.user, user))
        })
    }

    /// `user`'s heart of the song is taken back: no start brings it back.
    pub(super) fn forget_song_heart(&self, provider: &str, external_id: &str, user: &str) {
        if let Some(store) = self.song_hearts.get() {
            store.remove_person_song(user, provider, external_id);
        }
    }

    /// A family member is gone: their saved song hearts go with them.
    pub(super) fn forget_member_song_hearts(&self, user: &str) {
        if let Some(store) = self.song_hearts.get() {
            store.remove_person(user);
        }
    }

    /// Starts the saved song hearts of `phase` a restart interrupted, oldest first, each once in
    /// this process. A person whose music may not be fetched now is left to the change that lets
    /// them.
    pub(super) fn start_song_hearts(self: &Arc<Self>, phase: StartPhase) {
        self.start_song_hearts_where(|heart| {
            let theirs = match self.target_for(&heart.user) {
                HeartTarget::Library(AcquisitionTarget::Member(_)) => StartPhase::Members,
                HeartTarget::Library(AcquisitionTarget::Shared) => StartPhase::Owners,
                HeartTarget::Refused(_) => return false,
            };
            theirs == phase
        });
    }

    /// A family member was changed: their saved song hearts no chain has run in this process start.
    pub(super) fn start_song_hearts_of(self: &Arc<Self>, user: &str) {
        self.start_song_hearts_where(|heart| eq_ignore_case(&heart.user, user.trim()));
    }

    fn start_song_hearts_where(self: &Arc<Self>, wanted: impl Fn(&SavedSongHeart) -> bool) {
        let Some(store) = self.song_hearts.get().cloned() else {
            return;
        };
        let mut again: Vec<SavedSongHeart> = Vec::new();
        for heart in store.records() {
            if self.song_hearts_started.lock().contains(&heart.number) || !wanted(&heart) {
                continue;
            }
            // Two saved hearts of one person's song are one heart. A heart a hold lists is the
            // hold's, which starts it by its own way.
            if again
                .iter()
                .any(|known| known.is(&heart.user, &heart.provider, &heart.external_id))
                || self.song_hold_of(&heart)
            {
                store.remove(heart.number);
                continue;
            }
            again.push(heart);
        }
        let mut started = 0;
        for heart in &again {
            started += usize::from(self.start_song_heart(heart));
        }
        if started > 0 {
            info!("Started {started} hearted songs again that had not finished before the restart");
        }
    }

    /// Whether a hold of the song made for a heart lists `heart`'s person.
    fn song_hold_of(&self, heart: &SavedSongHeart) -> bool {
        self.extras.holds.as_ref().is_some_and(|holds| {
            holds
                .records_for(&track_base_key(&heart.provider, &heart.external_id))
                .iter()
                .any(|record| {
                    record.origin() == AcquisitionOrigin::Heart
                        && Self::outage_people(record)
                            .iter()
                            .flatten()
                            .any(|person| eq_ignore_case(person.trim(), heart.user.trim()))
                })
        })
    }

    /// Starts `heart`'s chain as its star did: its row, its waiting favorite, and its run, which a
    /// take-back reads. Whether it started: not for a person whose music may not be fetched now,
    /// nor a heart taken back or started meanwhile.
    fn start_song_heart(self: &Arc<Self>, heart: &SavedSongHeart) -> bool {
        let HeartTarget::Library(target) = self.target_for(&heart.user) else {
            return false;
        };
        let (provider, external_id, user) = (&heart.provider, &heart.external_id, &heart.user);
        // Under the book's lock, as a star's section is: a take-back either ended the record before
        // this, or finds the run.
        let id = {
            let mut book = self.book.lock();
            if !self.has_song_heart(provider, external_id, user)
                || !self.song_hearts_started.lock().insert(heart.number)
            {
                return false;
            }
            let known = heart.catalog.as_ref();
            if let Some(tracker) = self.tracker() {
                tracker.begin(
                    provider,
                    external_id,
                    Some(heart.song_id.as_str()).filter(|id| !id.is_empty()),
                    Some(user),
                    known.and_then(|song| song.artist.as_deref()),
                    known.and_then(|song| song.title.as_deref()),
                    known.and_then(|song| song.album.as_deref()),
                );
            }
            if heart.favorite
                && let Some(stars) = self.extras.stars.as_ref()
                && !stars.hold_again(provider, external_id, &heart.song_id, user)
            {
                info!(
                    "{user}'s hearted song {provider}:{external_id} downloads again; Octo has no sign-in of theirs after the restart, so it will not be favorited"
                );
            }
            book.register(&key_of(provider, external_id), names([user.as_str()]))
        };
        let mut run = self.book.wrap(id);
        run.saved = Some(heart.number);
        self.queue_heart(provider, external_id, Some(user), target, Some(run));
        true
    }
}
