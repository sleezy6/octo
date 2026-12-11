//! Deezer's barcodes for an album, for an Apple lookup by barcode
//! ([`crate::services::cover_art::BarcodeSource`]). Apple's album search leaves an explicit
//! release out now and then; its barcode finds it, and Deezer names an album's barcode
//! reliably and fast, where MusicBrainz is often busy. Asked first, MusicBrainz after it.

use std::sync::Arc;

use async_trait::async_trait;
use octo_core::common::SongIdentity;

use super::DeezerMetadataService;
use super::deezer_rate_limit_handler::AskFor;
use crate::services::cover_art::BarcodeSource;
use crate::services::cover_art::itunes_cover_art_lookup::album_titles;

/// How many of Deezer's matching albums have their barcode read: an album's explicit and clean
/// editions, and one more.
const ALBUMS_READ: usize = 3;

#[async_trait]
impl BarcodeSource for DeezerMetadataService {
    /// The barcodes of the Deezer albums that are this very album (artist and title the same,
    /// as Apple's own match asks), the explicit release's first. A cover's question, in the
    /// background lane.
    async fn barcodes_for(&self, artist: &str, album: &str) -> Vec<String> {
        let mut hits: Vec<_> = self
            .search_albums_for(&format!("{artist} {album}"), 10, true, AskFor::cover(true))
            .await
            .into_iter()
            .filter(|hit| {
                SongIdentity::same_text(album, artist, &hit.title, &hit.artist, Some(&album_titles()))
                    .is_same()
            })
            .collect();
        hits.sort_by_key(|hit| hit.explicit_lyrics != Some(true));
        let mut codes = Vec::new();
        for hit in hits.into_iter().take(ALBUMS_READ) {
            if let Some(code) = self.get_album_upc(&hit.deezer_id).await
                && !codes.contains(&code)
            {
                codes.push(code);
            }
        }
        codes
    }
}

/// Barcode sources asked in turn: the first that names any barcodes answers.
pub struct FirstBarcodes(pub Vec<Arc<dyn BarcodeSource>>);

#[async_trait]
impl BarcodeSource for FirstBarcodes {
    async fn barcodes_for(&self, artist: &str, album: &str) -> Vec<String> {
        for source in &self.0 {
            let codes = source.barcodes_for(artist, album).await;
            if !codes.is_empty() {
                return codes;
            }
        }
        Vec::new()
    }
}
