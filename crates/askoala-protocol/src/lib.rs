//! Askoala plugin protocol v1, shared by the host runtime and the plugin SDK
//! (`docs/design.md` sections 6.2–6.4).

pub mod framing;
pub mod limits;
pub mod manifest;
pub mod message;
pub mod view;

pub use manifest::ArgumentMode;
