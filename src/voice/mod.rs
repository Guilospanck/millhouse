//! Voice control without a screen: the microphone, speech to text (Whisper, on this
//! computer), what was meant (the owner's Claude Code, without tools) and the steps it may
//! choose from. What the steps do is the terminal app's (`crate::tui::voice`).

pub mod cli;
pub mod nav;
pub mod phrases;
pub mod record;
pub mod server;
pub mod settings;
pub mod steps;
pub mod transcribe;
pub mod understand;
