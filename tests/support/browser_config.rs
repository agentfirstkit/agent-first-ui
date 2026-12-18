pub fn browser_binary() -> String {
    let root = agent_first_ui::global_afui_root().expect("browser test launch file");
    let bytes = std::fs::read(root.join("config.json")).expect("browser test config");
    let config: serde_json::Value = serde_json::from_slice(&bytes).expect("valid browser config");
    config["browser_binary_path"]
        .as_str()
        .expect("the fixed test script selects a browser")
        .to_owned()
}
