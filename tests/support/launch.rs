use std::path::{Path, PathBuf};

pub fn configuration(root: &Path) -> PathBuf {
    std::fs::create_dir_all(root).unwrap();
    configuration_in(root, root)
}

pub fn configuration_in(directory: &Path, root: &Path) -> PathBuf {
    let path = directory.join("afui-launch.json");
    let staging = tempfile::NamedTempFile::new_in(directory).unwrap();
    serde_json::to_writer(
        staging.as_file(),
        &agent_first_ui::UiLaunchFile {
            config_directory_path: Some(root.to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    staging.persist(&path).unwrap();
    path
}
