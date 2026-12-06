use desktop_shell::{
    Delivery, Event, Notice, NotificationPolicy,
    instance::{Instance, acquire},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[tokio::test]
async fn per_profile_lease_and_activation() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a");
    let b = root.path().join("b");
    let count = Arc::new(AtomicUsize::new(0));
    let callbacks = count.clone();
    let sink: desktop_shell::Sink = Arc::new(move |e| {
        if let Event::Activate(a) = e {
            callbacks.fetch_add(1, Ordering::SeqCst);
            a.handled();
        }
    });
    let (first, second) = tokio::join!(acquire(&a, sink.clone()), acquire(&a, sink.clone()));
    let owner = match (first.unwrap(), second.unwrap()) {
        (Instance::Primary(p), Instance::Activated)
        | (Instance::Activated, Instance::Primary(p)) => p,
        _ => panic!("expected exactly one primary"),
    };
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(matches!(
        acquire(&b, sink.clone()).await.unwrap(),
        Instance::Primary(_)
    ));
    drop(owner);
    assert!(matches!(
        acquire(&a, sink).await.unwrap(),
        Instance::Primary(_)
    ));
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn wrong_activation_key_has_no_effect() {
    use interprocess::local_socket::{
        GenericNamespaced,
        tokio::{Stream, prelude::*},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profile");
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let _owner = acquire(
        &dir,
        Arc::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .await
    .unwrap();
    let endpoint: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join(".desktop-shell/activation.json")).unwrap())
            .unwrap();
    let name = format!("ducktracker-{}", endpoint["name"].as_str().unwrap())
        .to_ns_name::<GenericNamespaced>()
        .unwrap();
    let mut socket = Stream::connect(name).await.unwrap();
    let mut key: [u8; 32] = serde_json::from_value(endpoint["request"].clone()).unwrap();
    key[0] ^= 1;
    socket.write_all(&key).await.unwrap();
    let mut buf = [0; 1];
    assert_eq!(socket.read(&mut buf).await.unwrap(), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn receipt_requires_ui_acceptance() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("profile");
    let ignored = Arc::new(|_: Event| {});
    let _owner = acquire(&dir, ignored.clone()).await.unwrap();
    assert!(acquire(&dir, ignored).await.is_err());
}
#[tokio::test]
async fn toggle_applies_to_all_clones_before_backend_access() {
    let policy = NotificationPolicy::new(true);
    let worker = policy.clone();
    policy.set_enabled(false);
    assert_eq!(
        worker.send(Notice::Completed).await.unwrap(),
        Delivery::Suppressed
    );
    assert_eq!(
        worker.send(Notice::Failed).await.unwrap(),
        Delivery::Suppressed
    );
    policy.set_enabled(true);
    assert!(worker.enabled());
}
#[cfg(unix)]
#[tokio::test]
async fn rejects_shared_profile() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(acquire(root.path(), Arc::new(|_| {})).await.is_err());
}
