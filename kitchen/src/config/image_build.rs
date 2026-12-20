use laravel::config::Section;

/// Where the Kitchen builds a Dockerfile image (#472). Off unless an operator enrolls the Kitchen
/// with an image build service.
#[derive(Debug, Clone, Section)]
pub struct ImageBuild {
    /// The directory `sc-adm image-build enroll` wrote on the Kitchen's Machine. `sc` reads it;
    /// the Kitchen only passes it on. Unset or empty: a throwaway builder Box in the Launch Project.
    #[env("KITCHEN_IMAGE_BUILD_SERVICE")]
    pub service: Option<String>,
}

impl ImageBuild {
    pub fn service(&self) -> Option<&str> {
        self.service.as_deref().map(str::trim).filter(|dir| !dir.is_empty())
    }
}
