use serde::Deserialize;

/// What the Kitchen itself reads of a repository's `kitchen-setup.toml`. The Box reads the whole
/// file with `images/box/kitchen.py`, which is the strict reader; the Kitchen needs `[features]`
/// before the Machine exists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KitchenSetup {
    pub features: Features,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Features {
    /// `security.nesting` on the Box.
    pub nesting: Option<Need>,
    /// VMs on the Box: `/dev/kvm`, vsock and vhost-net.
    pub kvm: Option<Need>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Need {
    Required,
    Optional,
}

#[derive(Debug, thiserror::Error)]
#[error("kitchen-setup.toml: {0}")]
pub struct InvalidKitchenSetup(String);

impl KitchenSetup {
    pub fn parse(text: &str) -> Result<Self, InvalidKitchenSetup> {
        #[derive(Deserialize)]
        struct File {
            #[serde(default)]
            features: Features,
        }

        let file: File = toml::from_str(text).map_err(|error| InvalidKitchenSetup(error.message().to_owned()))?;

        Ok(Self {
            features: file.features,
        })
    }
}

/// What a Machine gets from its host at creation: `sc create --nesting --kvm --vsock`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostAccess {
    pub nesting: bool,
    pub kvm: bool,
    pub vsock: bool,
}

impl Features {
    /// The creations to try, in order. The first asks for everything; the second, when there is
    /// one, drops what the repository does not require, for a host that cannot give it.
    ///
    /// Every Box asks for `/dev/kvm`, as kitchen-setup's did: the pinned tools use it. Only
    /// `kvm = "required"` makes its absence stop the Launch.
    pub fn host_access(&self) -> Vec<HostAccess> {
        let wanted = HostAccess {
            nesting: self.nesting.is_some(),
            kvm: true,
            vsock: self.kvm.is_some(),
        };
        let required = HostAccess {
            nesting: self.nesting == Some(Need::Required),
            kvm: self.kvm == Some(Need::Required),
            vsock: self.kvm.is_some(),
        };

        if wanted == required {
            vec![wanted]
        } else {
            vec![wanted, required]
        }
    }
}
