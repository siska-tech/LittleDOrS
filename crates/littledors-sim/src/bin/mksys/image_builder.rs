use littledors_storage::{GEOMETRY, legacy_options};
use littlefs_rust::ImageBuilder as LegacyBuilder;

#[cfg(feature = "canonical-image")]
#[path = "canonical.rs"]
pub mod canonical;

#[cfg(not(feature = "canonical-image"))]
pub const FEATURE_REQUIRED: &str =
    "rebuild littledors-mksys with --features canonical-image to use this option";

pub enum ImageBuilder {
    Legacy(LegacyBuilder),
    #[cfg(feature = "canonical-image")]
    Canonical(canonical::Builder),
}

impl ImageBuilder {
    pub fn new(canonical: bool) -> Result<Self, String> {
        if canonical {
            #[cfg(feature = "canonical-image")]
            return Ok(Self::Canonical(canonical::Builder::default()));
            #[cfg(not(feature = "canonical-image"))]
            return Err(FEATURE_REQUIRED.into());
        }
        Ok(Self::Legacy(
            LegacyBuilder::new_with_options(GEOMETRY, legacy_options()).map_err(super::debug)?,
        ))
    }

    pub fn create_dir(&mut self, path: &str) -> Result<(), String> {
        match self {
            Self::Legacy(builder) => builder.create_dir(path).map(|_| ()).map_err(super::debug),
            #[cfg(feature = "canonical-image")]
            Self::Canonical(builder) => {
                builder.directory(path.as_bytes());
                Ok(())
            }
        }
    }

    pub fn add_ctz_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        match self {
            Self::Legacy(builder) => builder
                .add_ctz_file(path, data)
                .map(|_| ())
                .map_err(super::debug),
            #[cfg(feature = "canonical-image")]
            Self::Canonical(builder) => {
                builder.file(path.as_bytes(), data);
                Ok(())
            }
        }
    }

    pub fn add_inline_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        match self {
            Self::Legacy(builder) => builder
                .add_inline_file(path, data)
                .map(|_| ())
                .map_err(super::debug),
            #[cfg(feature = "canonical-image")]
            Self::Canonical(builder) => {
                builder.file(path.as_bytes(), data);
                Ok(())
            }
        }
    }

    pub fn build(self) -> Result<Vec<u8>, String> {
        match self {
            Self::Legacy(builder) => builder.build().map_err(super::debug),
            #[cfg(feature = "canonical-image")]
            Self::Canonical(builder) => builder.build(littledors_storage::IMAGE_SIZE),
        }
    }
}
