//! Seletor nativo que nunca bloqueia o frame.
//!
//! Molde: `local-pdf/crates/ui-egui/src/pickers.rs` (lá os comentários
//! explicam o porquê do `AsyncFileDialog`: modal síncrono re-entra no handler
//! do winit e aborta a app). Versão mínima dos pilotos: um seletor por vez,
//! resposta drenada no frame seguinte (`take` no início do `fn ui`, como o
//! `updater.tick`).
//!
//! Backends do rfd 0.17 (defaults): Windows = diálogo nativo; Linux = portal
//! XDG via zbus (Rust puro, fallback Zenity). macOS não é alvo dos pilotos;
//! se um dia for, criar o future na main thread antes de spawnar (ver
//! local-pdf).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Escolha pronta, consumida num frame posterior.
pub enum Picked {
    /// Pasta escolhida num `ask_folder`.
    Folder(PathBuf),
}

/// Seletor em andamento + escolhas prontas.
#[derive(Default)]
pub struct Pickers {
    showing: Arc<AtomicBool>,
    done: Arc<Mutex<Vec<Picked>>>,
}

impl Pickers {
    /// Um seletor está aberto (ou a resposta ainda espera o frame)?
    pub fn busy(&self) -> bool {
        self.showing.load(Ordering::SeqCst)
    }

    /// Whether a dialog is open or its answer still waits for the frame: closing the app now would lose it.
    pub fn pending(&self) -> bool {
        self.busy() || !self.done.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
    }

    /// As an open dialog leaves it (tests).
    #[cfg(test)]
    pub fn pretend_open(&self, open: bool) {
        self.showing.store(open, Ordering::SeqCst);
    }

    /// Pede uma pasta (`start` opcional = diretório inicial). A resposta sai
    /// em [`Self::take`] num frame posterior; cancelamento = silêncio.
    /// `false` = já há um seletor aberto (ou a thread não subiu).
    pub fn ask_folder(&self, ctx: &egui::Context, start: Option<&str>) -> bool {
        if self.busy() {
            return false;
        }
        let start = start.filter(|s| !s.is_empty()).map(str::to_owned);
        self.showing.store(true, Ordering::SeqCst);
        let showing = self.showing.clone();
        let done = self.done.clone();
        let ctx = ctx.clone(); // Arc interno: barato; a thread exige 'static
        let started = std::thread::Builder::new()
            .name("file-picker".into())
            .spawn(move || {
                if let Some(folder) = crate::system::pick_folder(start) {
                    done.lock().unwrap_or_else(PoisonError::into_inner).push(Picked::Folder(folder));
                }
                showing.store(false, Ordering::SeqCst);
                ctx.request_repaint(); // acorda o frame que consome a resposta
            })
            .is_ok();
        if !started {
            // No dialog will ever close: the next request may try again.
            self.showing.store(false, Ordering::SeqCst);
        }
        started
    }

    /// Escolhas prontas — o frame que consome limpa a fila.
    pub fn take(&self) -> Vec<Picked> {
        std::mem::take(&mut *self.done.lock().unwrap_or_else(PoisonError::into_inner))
    }
}
