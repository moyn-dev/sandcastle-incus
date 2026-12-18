//! A Launch: making a Box for a Launch Target, or bringing its Box up to date.

mod bake;
mod box_files;
mod first_thread;
mod kitchen_setup;
mod pasted;
mod run;
mod secrets;
mod start;
mod target;
mod toml_1_0;

pub use self::bake::bake;
pub use self::box_files::archive as box_files_archive;
pub use self::first_thread::FirstThread;
pub use self::kitchen_setup::{
    Features, Grant, GrantTarget, HostAccess, InvalidKitchenSetup, InvalidSiblings, KitchenSetup, LeftOut, MAX_GRANTS,
    MAX_SIBLINGS, Need, Packages, ReadSetup, SecretAsk, SecretName, SiblingName, Siblings,
};
pub use self::pasted::{NotATarget, pasted};
pub use self::run::{conclude, run};
pub use self::secrets::BoxSecrets;
pub use self::start::{Checked, Refusal, Started, box_name, check, start};
pub use self::target::{BoxName, InvalidBoxName, InvalidTarget, LaunchTarget, TargetKind};
