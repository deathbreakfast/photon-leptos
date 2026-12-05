//! Shared app state: Photon handle and an in-memory note list.

use std::sync::{Arc, Mutex, PoisonError};

use axum::extract::FromRef;
use leptos::prelude::*;
use photon::Photon;
use photon_axum::HasPhoton;

use crate::notes::Note;

/// Notes shared so far.
#[derive(Default)]
pub struct NoteStore {
    notes: Mutex<Vec<Note>>,
}

impl NoteStore {
    /// Store a note and return it.
    pub fn add(&self, to: String, from: String) -> Note {
        let mut notes = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        let note = Note {
            id: format!("note-{}", notes.len() + 1),
            to,
            from,
        };
        notes.push(note.clone());
        note
    }

    /// Notes addressed to `user`.
    pub fn for_user(&self, user: &str) -> Vec<Note> {
        self.notes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|n| n.to == user)
            .cloned()
            .collect()
    }
}

/// Axum + Leptos combined state.
#[derive(Clone)]
pub struct AppState {
    /// Leptos configuration.
    pub leptos_options: LeptosOptions,
    /// In-memory notes.
    pub notes: Arc<NoteStore>,
    /// Process-wide Photon handle.
    pub photon: Arc<Photon>,
}

impl HasPhoton for AppState {
    fn photon_arc(&self) -> Arc<Photon> {
        Arc::clone(&self.photon)
    }

    fn allow_ws_origin(&self, _origin: Option<&str>) -> bool {
        // Loopback teaching host only; see secure-refetch-host for a real Origin allowlist.
        true
    }
}

impl FromRef<AppState> for LeptosOptions {
    fn from_ref(state: &AppState) -> LeptosOptions {
        state.leptos_options.clone()
    }
}
