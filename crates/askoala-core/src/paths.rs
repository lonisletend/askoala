use std::{
    env, fs,
    path::{Path, PathBuf},
};

use thiserror::Error;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

#[derive(Debug, Error)]
pub enum PathError {
    #[error("HOME is not set and no XDG override was provided")]
    HomeMissing,
    #[error("failed to create directory {path}: {source}")]
    Create {
        path: String,
        source: std::io::Error,
    },
    #[error("failed to secure directory {path}: {source}")]
    Permissions {
        path: String,
        source: std::io::Error,
    },
}

impl AppPaths {
    /// Resolves and creates Askoala's XDG directories.
    ///
    /// # Errors
    ///
    /// Returns an error when no home directory is available or a directory cannot be secured.
    pub fn discover() -> Result<Self, PathError> {
        let home = env::var_os("HOME").map(PathBuf::from);
        let config = xdg_root("XDG_CONFIG_HOME", home.as_deref(), ".config")?;
        let state = xdg_root("XDG_STATE_HOME", home.as_deref(), ".local/state")?;
        let cache = xdg_root("XDG_CACHE_HOME", home.as_deref(), ".cache")?;
        let data = xdg_root("XDG_DATA_HOME", home.as_deref(), ".local/share")?;
        let runtime =
            env::var_os("XDG_RUNTIME_DIR").map_or_else(|| state.join("runtime"), PathBuf::from);

        Self::from_roots(&config, &state, &cache, &data, &runtime)
    }

    /// Creates application paths below explicit XDG roots.
    ///
    /// # Errors
    ///
    /// Returns an error when a directory cannot be created or secured.
    pub fn from_roots(
        config: &Path,
        state: &Path,
        cache: &Path,
        data: &Path,
        runtime: &Path,
    ) -> Result<Self, PathError> {
        let paths = Self {
            config_dir: config.join("askoala"),
            state_dir: state.join("askoala"),
            cache_dir: cache.join("askoala"),
            data_dir: data.join("askoala"),
            runtime_dir: runtime.join("askoala"),
        };
        paths.ensure()?;
        Ok(paths)
    }

    #[cfg(test)]
    pub(crate) fn for_test(root: &Path) -> Result<Self, PathError> {
        Self::from_roots(
            &root.join("config"),
            &root.join("state"),
            &root.join("cache"),
            &root.join("data"),
            &root.join("runtime"),
        )
    }

    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    #[must_use]
    pub fn database_file(&self) -> PathBuf {
        self.state_dir.join("state.sqlite")
    }

    fn ensure(&self) -> Result<(), PathError> {
        for path in [
            &self.config_dir,
            &self.state_dir,
            &self.cache_dir,
            &self.data_dir,
            &self.runtime_dir,
        ] {
            fs::create_dir_all(path).map_err(|source| PathError::Create {
                path: path.display().to_string(),
                source,
            })?;
            secure_directory(path)?;
        }
        Ok(())
    }
}

fn xdg_root(variable: &str, home: Option<&Path>, fallback: &str) -> Result<PathBuf, PathError> {
    env::var_os(variable).map(PathBuf::from).map_or_else(
        || {
            home.map(|path| path.join(fallback))
                .ok_or(PathError::HomeMissing)
        },
        Ok,
    )
}

#[cfg(unix)]
fn secure_directory(path: &Path) -> Result<(), PathError> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|source| {
        PathError::Permissions {
            path: path.display().to_string(),
            source,
        }
    })
}

#[cfg(not(unix))]
fn secure_directory(_path: &Path) -> Result<(), PathError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn creates_private_xdg_directories() {
        let root = TempDir::new().unwrap();
        let paths = AppPaths::for_test(root.path()).unwrap();

        assert!(paths.config_dir.is_dir());
        assert!(paths.state_dir.is_dir());
        assert!(paths.cache_dir.is_dir());
        assert!(paths.data_dir.is_dir());
        assert!(paths.runtime_dir.is_dir());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(paths.state_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
    }
}
