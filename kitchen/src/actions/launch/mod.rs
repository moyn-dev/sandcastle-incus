//! A Launch: making a Box for a Launch Target, or bringing its Box up to date.

mod another;
mod bake;
mod box_files;
mod build_output;
mod dockerfile_image;
mod dockerfile_rebuild;
mod first_thread;
mod image_snapshot;
mod image_wait;
mod kitchen_setup;
mod link;
mod pasted;
mod run;
mod secrets;
mod start;
mod target;
mod toml_1_0;
mod tool_bundle;

pub use self::another::{InvalidRequestKey, RequestKey};
pub use self::bake::bake;
pub use self::box_files::{PINS_DIGEST, archive as box_files_archive, box_file, box_files};
pub use self::dockerfile_image::{BuildKey, KeyInputs, build_key};
pub use self::dockerfile_rebuild::{rebuild as rebuild_dockerfile_image, rebuild_machine, start_rebuild};
pub use self::first_thread::FirstThread;
pub use self::image_snapshot::{
    ContextEntry, ContextFile, IgnoreRules, ImageAt, Legacy, MAX_CONTEXT_BYTES, MAX_CONTEXT_FILES, MAX_IGNORE_BYTES,
    MAX_RECIPE_BYTES, MAX_SETUP_BYTES, Snapshot, SnapshotRefused, image_at,
};
pub use self::image_wait::{Waiting, give_up_stalled as give_up_stalled_image_waits, poll as await_image};
pub use self::kitchen_setup::{
    ContextPath, Features, Grant, GrantTarget, HostAccess, ImageConfig, InvalidKitchenSetup, InvalidSiblings,
    KitchenSetup, LeftOut, MAX_GRANTS, MAX_SIBLINGS, Need, Packages, ReadImage, ReadSetup, RepoPath, SecretAsk,
    SecretName, SiblingName, Siblings,
};
pub use self::link::{
    LinkLaunch, LinkRefused, read_secret_hash, run as run_link, start as start_link, under_way as link_under_way,
};
pub use self::pasted::{NotATarget, pasted};
pub use self::run::{conclude, run};
pub use self::secrets::BoxSecrets;
pub use self::start::{
    AppMissing, Checked, Found, InvalidWhich, Outcome, Picked, Refusal, Started, Via, Which, box_name, check, start,
    start_as,
};
pub use self::target::{
    BoxName, CanonicalUrl, InvalidBoxName, InvalidTarget, LINK_KIND, LaunchTarget, LinkSource, LinkTarget, Target,
    TargetKind, stored_repository,
};
pub use self::tool_bundle::{Bundle, Holds, LinuxArch, Manifest, Refused, Store, Tool, ToolBundles, receive_command};
