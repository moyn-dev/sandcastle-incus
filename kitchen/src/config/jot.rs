use laravel::config::Section;

#[derive(Debug, Clone, Section)]
pub struct Jot {
    #[env("KITCHEN_JOT_URL", default = "https://jot.moyn.dev")]
    pub url: String,
}
