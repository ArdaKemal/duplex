pub mod log;

pub use uuid::Uuid;

macro_rules! ids {
    ($($name:ident),*) => {$(
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub struct $name(pub Uuid);

        impl $name {
            pub fn generate() -> Self {
                Self(Uuid::new_v4())
            }
        }
    )*};
}

ids!(WorkspaceId, ProjectId, ChannelId, MessageId, PeerId, PinId, VoiceRoomId);

#[derive(Debug, Clone)]
pub struct Channel {
    pub id: ChannelId,
    pub name: String,
    pub project: Option<ProjectId>,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub badge: String,
    pub root_dir: Option<String>,
    pub exclusions: Vec<String>,
}
