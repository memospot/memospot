pub use sea_orm_migration::migrator::MigratorTraitSelf;
pub use sea_orm_migration::prelude::*;

mod resource_path;

mod m20220220_000001_migrate_resource_paths;
mod m20240522_000002_migrate_resource_paths;
mod m20240525_000001_storage_settings;
mod m20250221_000001_memospot_v1;

use std::path::PathBuf;

/// Memospot migrations, configured with the resolved data directories.
///
/// The resource-path migrations strip absolute prefixes under these
/// directories (plus legacy system prefixes). The directories are explicit
/// constructor input, held by this instance: no process-global state, so
/// two migrators with different directories are independent.
pub struct Migrator {
    resource_paths: Vec<String>,
}

impl Migrator {
    /// Create a migrator whose resource-path migrations relativize paths
    /// under the given resolved data directories.
    ///
    /// Migrations must not re-derive the data directory: a second resolver
    /// with divergent semantics previously omitted the real data directory
    /// on XDG-based systems. The caller, which already resolved the
    /// directories, supplies them here.
    pub fn new(data_directories: impl IntoIterator<Item = PathBuf>) -> Self {
        let injected: Vec<String> = data_directories
            .into_iter()
            .map(|directory| resource_path::norm_suffix(directory.to_string_lossy().as_ref()))
            .collect();
        Self {
            resource_paths: resource_path::build_path_list(&injected),
        }
    }
}

#[async_trait::async_trait]
impl MigratorTraitSelf for Migrator {
    fn migrations(&self) -> Vec<Box<dyn MigrationTrait>> {
        // Migration list.
        vec![
            Box::new(m20220220_000001_migrate_resource_paths::Migration {
                resource_paths: self.resource_paths.clone(),
            }),
            Box::new(m20240522_000002_migrate_resource_paths::Migration {
                resource_paths: self.resource_paths.clone(),
            }),
            Box::new(m20240525_000001_storage_settings::Migration),
            Box::new(m20250221_000001_memospot_v1::Migration),
        ]
    }

    // Override the name of migration table.
    fn migration_table_name(&self) -> DynIden {
        Alias::new("memospot_migrations").into_iden()
    }
}
