use laravel::config::Section;

/// The `t3-attention` tick, which reads every running Box's T3 threads in the background (#462).
#[derive(Debug, Clone, Section)]
pub struct Attention {
    /// On unless turned off. Tests turn it off: a test that serves the Kitchen on a real port
    /// would otherwise have its server read Boxes beside what the test asserts.
    #[env("KITCHEN_T3_ATTENTION", default = true)]
    pub tick: bool,
}
