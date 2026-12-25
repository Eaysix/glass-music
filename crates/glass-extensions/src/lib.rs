//! Extensiones de Glass Music: proveedores de metadatos y letras en JavaScript (QuickJS),
//! compatibles con el formato de manifiesto de Mornye/SpotiFLAC.
//!
//! Límites deliberados: sin descargas de audio, sin acceso a archivos, sin sesiones
//! firmadas con servidores externos y solo HTTPS a los dominios que declara el manifiesto.

mod host;
pub mod manager;
pub mod manifest;
pub mod package;
pub mod policy;
pub mod results;
pub mod runtime;

pub use host::LogEntry;
pub use manager::{Installed, Listing, Manager, ProviderError, Search, TrackQuery};
pub use manifest::Manifest;
pub use package::Preview;
pub use results::{LyricsCandidate, MetadataCandidate};
