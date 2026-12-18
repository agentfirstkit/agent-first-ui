//! One isolated process owns all environment changes in this test binary.
#![cfg(feature = "web")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use agent_first_ui::{
    Error, LAUNCH_FILE_ENV, UiErrorKind, UiLaunchFile, UiSession, UiSessionMetadata, UiUpstream,
    list_sessions,
};

#[test]
fn launcher_context_is_validated_once_and_carried_without_interpretation() {
    let config = tempfile::tempdir().unwrap();
    let path = config.path().join("launch.json");
    let write_context = |context: &str| {
        let launch = UiLaunchFile {
            config_directory_path: Some(config.path().to_owned()),
            context: Some(context.to_owned()),
            ..Default::default()
        };
        std::fs::write(&path, serde_json::to_vec(&launch).unwrap()).unwrap();
    };
    write_context("host:任务/42");
    // SAFETY: this binary has one synchronous test and no background tasks.
    unsafe { std::env::set_var(LAUNCH_FILE_ENV, &path) };
    let session = UiSession::<()>::new("inspector", "console").unwrap();
    assert_eq!(session.metadata().context.as_deref(), Some("host:任务/42"));
    let session = session.with_context("explicit").unwrap();
    assert_eq!(session.metadata().context.as_deref(), Some("explicit"));
    let mut legacy = serde_json::to_value(session.metadata()).unwrap();
    legacy.as_object_mut().unwrap().remove("context");
    assert_eq!(
        serde_json::from_value::<UiSessionMetadata>(legacy)
            .unwrap()
            .context,
        None
    );

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream = UiUpstream::new(
        "inspector",
        "console",
        format!("http://{}/", listener.local_addr().unwrap()),
    )
    .unwrap();
    write_context("later");
    let announced = upstream.announce().unwrap();
    let entries = list_sessions().unwrap();
    assert_eq!(entries[0].context.as_deref(), Some("host:任务/42"));
    assert!(format!("{:?}", entries[0]).contains("host:任务/42"));
    drop(announced);
    for value in ["", "line\nbreak", "tab\there", "\u{7f}", &"界".repeat(257)] {
        write_context(value);
        let Err(error) = UiSession::<()>::new("inspector", "console") else {
            unreachable!("invalid context accepted")
        };
        assert!(matches!(error, Error::InvalidSessionContext));
        assert_eq!(error.kind(), UiErrorKind::SessionContextInvalid);
        assert_eq!(error.kind().as_str(), "session_context_invalid");
        assert!(UiUpstream::new("inspector", "console", "http://127.0.0.1/").is_err());
    }
    write_context(&"界".repeat(256));
    assert!(UiSession::<()>::new("inspector", "console").is_ok());
    std::fs::write(&path, [0xff]).unwrap();
    assert!(matches!(
        UiSession::<()>::new("inspector", "console"),
        Err(Error::LaunchFileInvalid(_))
    ));
}
