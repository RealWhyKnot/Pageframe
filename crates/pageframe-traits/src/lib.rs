//! Types and traits to enable interoperability between the other Pageframe crates without
//! circular or unnecessary dependencies.

pub mod deep_stack;
pub mod devtools;
pub mod events;
pub mod navigation;
pub mod net;
pub mod node_id;
#[cfg(feature = "retained-scene")]
pub mod scene_fragment;
pub mod shell;

pub use node_id::NodeId;
pub use smol_str::SmolStr;
