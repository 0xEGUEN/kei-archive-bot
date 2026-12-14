pub mod audio_stream;
pub mod player;
pub mod resolver;
pub mod spotify;
pub mod youtube;

pub use player::spawn_music_player;
pub use resolver::{resolve_input, ResolvedInput};
