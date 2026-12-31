#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: tests may unwrap"
)]
//! Each store, reading and writing real objects, and S3 signing, which needs no network.
//! The S3 round trip needs an endpoint: it runs with `--ignored` and `AXA_TEST_S3_URL`.

use std::time::Duration;

use axa_storage_with_apache_arrow_and_aws::{
    Error, Key, Storage, install_provider, object_store::aws::AmazonS3Builder,
};
use bytes::Bytes;

async fn round_trip(storage: &Storage) {
    let key = Key::new("avatars/42.png").unwrap();
    assert_eq!(storage.get_limited(&key, 100).await.unwrap(), None);
    assert_eq!(storage.head(&key).await.unwrap(), None);
    storage
        .put(&key, Bytes::from_static(b"twelve bytes"))
        .await
        .unwrap();
    assert_eq!(
        storage.get_limited(&key, 100).await.unwrap().as_deref(),
        Some(&b"twelve bytes"[..])
    );
    assert_eq!(storage.head(&key).await.unwrap().unwrap().size, 12);
    assert!(matches!(
        storage.get_limited(&key, 11).await,
        Err(Error::TooLarge { size: 12 })
    ));
    assert_eq!(
        storage.get_limited(&key, 12).await.unwrap().as_deref(),
        Some(&b"twelve bytes"[..]),
        "an object of exactly the limit is read"
    );
    let empty_key = Key::new("empty.bin").unwrap();
    storage.put(&empty_key, Bytes::new()).await.unwrap();
    assert_eq!(
        storage.get_limited(&empty_key, 0).await.unwrap().as_deref(),
        Some(&b""[..]),
        "a zero-byte object fits within limit 0"
    );
    storage.delete(&empty_key).await.unwrap();
    assert!(matches!(Key::new("a%20b"), Err(Error::BadKey)));
    storage.put(&key, Bytes::from_static(b"two")).await.unwrap();
    assert_eq!(
        storage.head(&key).await.unwrap().unwrap().size,
        3,
        "replaced"
    );
    storage.delete(&key).await.unwrap();
    assert_eq!(storage.head(&key).await.unwrap(), None);
    storage.delete(&key).await.unwrap();
    assert!(matches!(
        storage.presigned_get(&key, Duration::from_mins(5)).await,
        Err(Error::NotSupported)
    ));
}

#[tokio::test]
async fn the_memory_store_reads_and_writes() {
    let storage = Storage::from_url("memory:", false).unwrap();
    assert_eq!(storage.backend_kind(), "memory");
    round_trip(&storage).await;
}

#[cfg(unix)]
#[tokio::test]
async fn the_local_store_reads_and_writes_inside_its_directory() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("files");
    std::fs::create_dir(&inside).unwrap();
    let storage = Storage::from_url(&format!("file://{}", inside.display()), true).unwrap();
    assert_eq!(storage.backend_kind(), "local");
    round_trip(&storage).await;
    storage
        .put(&Key::new("a/b.txt").unwrap(), Bytes::from_static(b"x"))
        .await
        .unwrap();
    assert!(inside.join("a/b.txt").is_file(), "under its directory");
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        1,
        "and nowhere beside it"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn the_local_store_refuses_symlinks_inside_its_directory() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("files");
    std::fs::create_dir(&root).unwrap();
    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, b"secret").unwrap();
    let outside_dir = dir.path().join("outside_dir");
    std::fs::create_dir(&outside_dir).unwrap();
    std::fs::write(outside_dir.join("note.txt"), b"secret").unwrap();

    symlink(&outside, root.join("leak.txt")).unwrap();
    symlink(&outside_dir, root.join("sub")).unwrap();

    let storage = Storage::local(&root).unwrap();
    for bad in [
        Key::new("leak.txt").unwrap(),
        Key::new("sub/note.txt").unwrap(),
        Key::new("sub/new.txt").unwrap(),
    ] {
        assert!(
            matches!(storage.get_limited(&bad, 100).await, Err(Error::BadKey)),
            "get_limited {bad:?}"
        );
        assert!(
            matches!(storage.head(&bad).await, Err(Error::BadKey)),
            "head {bad:?}"
        );
        assert!(
            matches!(
                storage.put(&bad, Bytes::from_static(b"x")).await,
                Err(Error::BadKey)
            ),
            "put {bad:?}"
        );
        assert!(
            matches!(storage.delete(&bad).await, Err(Error::BadKey)),
            "delete {bad:?}"
        );
    }
    assert_eq!(std::fs::read(&outside).unwrap(), b"secret");
    assert!(!outside_dir.join("new.txt").exists());
}

/// STO-3: a key that names only a directory, or runs through an object, names no
/// object, in the local store as in memory.
#[cfg(unix)]
#[tokio::test]
async fn a_key_that_names_no_object_is_missing_in_every_store() {
    let dir = tempfile::tempdir().unwrap();
    for storage in [Storage::memory(), Storage::local(dir.path()).unwrap()] {
        let object = Key::new("a/b").unwrap();
        storage
            .put(&object, Bytes::from_static(b"x"))
            .await
            .unwrap();
        for missing in ["a", "a/b/c", "a/b/c/d"] {
            let key = Key::new(missing).unwrap();
            assert_eq!(storage.head(&key).await.unwrap(), None, "head {missing}");
            assert_eq!(
                storage.get_limited(&key, 100).await.unwrap(),
                None,
                "get_limited {missing}"
            );
            storage.delete(&key).await.expect(missing);
        }
        assert_eq!(
            storage.head(&object).await.unwrap().unwrap().size,
            1,
            "and the object beside them stays"
        );
    }
}

/// STO-4: a directory that another writer swaps for a symlink, again and again, while
/// the store works in it, never leads a read or a write outside.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_local_store_stays_inside_while_a_directory_is_swapped_for_a_symlink() {
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("files");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("note.txt"), b"secret").unwrap();
    std::fs::write(outside.join("keep.txt"), b"secret").unwrap();
    let storage = Storage::local(&root).unwrap();

    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let swapper = std::thread::spawn({
        let (stop, sub, aside) = (stop.clone(), root.join("sub"), root.join("aside"));
        let link = dir.path().join("link");
        let outside = outside.clone();
        move || {
            while !stop.load(Ordering::Relaxed) {
                symlink(&outside, &link).unwrap();
                // The store may make `sub` anew between these, so a rename may fail.
                let _ = std::fs::rename(&sub, &aside);
                let _ = std::fs::rename(&link, &sub);
                std::thread::yield_now();
                let _ = std::fs::remove_file(&sub);
                let _ = std::fs::remove_file(&link);
                let _ = std::fs::rename(&aside, &sub);
                let _ = std::fs::remove_dir_all(&aside);
            }
        }
    });

    let note = Key::new("sub/note.txt").unwrap();
    let new = Key::new("sub/new.txt").unwrap();
    let keep = Key::new("sub/keep.txt").unwrap();
    let mut leaked = false;
    for _ in 0..3000_u32 {
        // Each may fail while the link is there; none may reach through it.
        let _ = storage.put(&new, Bytes::from_static(b"x")).await;
        let _ = storage.put(&note, Bytes::from_static(b"x")).await;
        let read = storage.get_limited(&note, 100).await;
        leaked |= matches!(&read, Ok(Some(bytes)) if bytes.as_ref() == b"secret");
        leaked |= matches!(storage.head(&keep).await, Ok(Some(meta)) if meta.size == 6);
        let _ = storage.delete(&keep).await;
    }
    stop.store(true, Ordering::Relaxed);
    swapper.join().unwrap();

    assert!(!leaked, "read through the symlink");
    assert_eq!(std::fs::read(outside.join("note.txt")).unwrap(), b"secret");
    assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"secret");
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 2, "written");
}

/// STO-4: the directory is opened once, so a symlink later put in its place is not
/// followed.
#[cfg(unix)]
#[tokio::test]
async fn the_local_store_keeps_to_the_directory_it_opened() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("files");
    std::fs::create_dir(&root).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let storage = Storage::local(&root).unwrap();

    let moved = dir.path().join("moved");
    std::fs::rename(&root, &moved).unwrap();
    std::os::unix::fs::symlink(&outside, &root).unwrap();

    let key = Key::new("a/b.txt").unwrap();
    storage.put(&key, Bytes::from_static(b"x")).await.unwrap();
    assert!(moved.join("a/b.txt").is_file());
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
}

/// STO-4: the local store does what `object_store` did with the same names, so files
/// written before it still read, and what is not a file is not read as one.
#[cfg(unix)]
#[tokio::test]
async fn the_local_store_keeps_object_stores_names_and_reads_only_files() {
    use axa_storage_with_apache_arrow_and_aws::object_store::{
        ObjectStoreExt, PutPayload, path::Path,
    };

    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::local(dir.path()).unwrap();
    let key = Key::new("a#b/c*d é.txt").unwrap();
    storage
        .store()
        .put(&Path::from(key.as_str()), PutPayload::from_static(b"old"))
        .await
        .unwrap();
    assert_eq!(
        storage.get_limited(&key, 10).await.unwrap().as_deref(),
        Some(&b"old"[..])
    );
    storage.put(&key, Bytes::from_static(b"new")).await.unwrap();
    let read = storage
        .store()
        .get(&Path::from(key.as_str()))
        .await
        .unwrap();
    assert_eq!(&read.bytes().await.unwrap()[..], b"new");

    // A directory is no object, to read or to write over, and no staged file is left.
    let directory = Key::new("a#b").unwrap();
    assert_eq!(storage.get_limited(&directory, 10).await.unwrap(), None);
    assert_eq!(storage.head(&directory).await.unwrap(), None);
    assert!(matches!(
        storage.put(&directory, Bytes::from_static(b"x")).await,
        Err(Error::Store(_))
    ));
    // There is no object there to delete, and the directory stays.
    storage.delete(&directory).await.unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

    // Nor is anything under a file.
    storage
        .put(&Key::new("file").unwrap(), Bytes::from_static(b"x"))
        .await
        .unwrap();
    let under = Key::new("file/x").unwrap();
    assert_eq!(storage.get_limited(&under, 10).await.unwrap(), None);
    assert_eq!(storage.head(&under).await.unwrap(), None);
    storage.delete(&under).await.unwrap();
    assert!(matches!(
        storage.put(&under, Bytes::from_static(b"x")).await,
        Err(Error::Store(_))
    ));

    // A socket is not a file.
    let _socket = std::os::unix::net::UnixListener::bind(dir.path().join("socket")).unwrap();
    assert!(matches!(
        storage.get_limited(&Key::new("socket").unwrap(), 10).await,
        Err(Error::Store(_))
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn local_store_handles_stage_collision_relative_file_url_and_sync_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::local(dir.path()).unwrap();

    // An existing staging file name is skipped rather than failing the write.
    std::fs::write(dir.path().join("#stage#1"), b"leftover").unwrap();
    let fresh = Key::new("fresh.txt").unwrap();
    storage
        .put(&fresh, Bytes::from_static(b"written"))
        .await
        .unwrap();
    assert_eq!(
        storage.get_limited(&fresh, 16).await.unwrap().as_deref(),
        Some(&b"written"[..])
    );

    // Relative `file://` URLs are rejected, and memory storage cannot presign.
    assert!(matches!(
        Storage::from_url("file://relative/path", false),
        Err(Error::Url)
    ));
    assert!(matches!(
        Storage::memory()
            .presigned_get(&fresh, Duration::from_secs(60))
            .await,
        Err(Error::NotSupported)
    ));

    // Outside a Tokio runtime, local operations run synchronously without panicking.
    let root_path = dir.path().to_path_buf();
    std::thread::spawn(move || {
        use std::task::{Context, Poll, Waker};
        let sync_storage = Storage::local(&root_path).unwrap();
        let fut = std::pin::pin!(sync_storage.head(&fresh));
        let mut cx = Context::from_waker(Waker::noop());
        match fut.poll(&mut cx) {
            Poll::Ready(Ok(Some(meta))) => assert_eq!(meta.size, 7),
            other => panic!("expected Ready(Ok(Some(_))), got {other:?}"),
        }
    })
    .join()
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn local_store_writes_and_replaces_max_length_path_components() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::local(dir.path()).unwrap();
    for len in [253_usize, 254_usize, 255_usize] {
        let segment = "a".repeat(len);
        let key = Key::new(format!("long/{segment}")).unwrap();
        storage
            .put(&key, Bytes::from_static(b"first"))
            .await
            .unwrap();
        assert_eq!(
            storage.get_limited(&key, 64).await.unwrap().as_deref(),
            Some(&b"first"[..])
        );
        storage
            .put(&key, Bytes::from_static(b"second"))
            .await
            .unwrap();
        assert_eq!(
            storage.get_limited(&key, 64).await.unwrap().as_deref(),
            Some(&b"second"[..])
        );
        assert_eq!(storage.head(&key).await.unwrap().map(|m| m.size), Some(6));
        storage.delete(&key).await.unwrap();
        assert_eq!(storage.head(&key).await.unwrap(), None);
    }
}

#[tokio::test]
async fn s3_signs_a_url_for_one_object_for_a_time() {
    install_provider();
    let s3 = AmazonS3Builder::new()
        .with_bucket_name("files")
        .with_region("eu-west-2")
        .with_access_key_id("AKIDEXAMPLE")
        .with_secret_access_key("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY")
        .build()
        .unwrap();
    let prefix = Key::new("tenant-a").unwrap();
    let storage = Storage::s3(s3, Some(&prefix));
    let key = Key::new("avatars/42.png").unwrap();
    for (url, method) in [
        (
            storage
                .presigned_get(&key, Duration::from_mins(5))
                .await
                .unwrap(),
            "GET",
        ),
        (
            storage
                .presigned_put(&key, Duration::from_mins(5))
                .await
                .unwrap(),
            "PUT",
        ),
    ] {
        assert!(url.starts_with("https://"), "{method}: {url}");
        assert!(
            url.contains("/tenant-a/avatars/42.png?"),
            "{method}: under the prefix: {url}"
        );
        assert!(url.contains("X-Amz-Expires=300"), "{method}: {url}");
        assert!(url.contains("X-Amz-Signature="), "{method}: {url}");
        assert!(
            !url.contains("wJalrXUtnFEMI"),
            "{method}: the secret stays out"
        );
    }
    assert!(!format!("{storage:?}").contains("AKIDEXAMPLE"));
}

#[tokio::test]
async fn s3_over_tls_with_no_server_is_an_error_and_not_a_panic() {
    // rustls panics at the first connection when it has two providers and none chosen,
    // so this reaches the TLS client: nothing listens on the discard port.
    install_provider();
    let s3 = AmazonS3Builder::new()
        .with_bucket_name("files")
        .with_region("eu-west-2")
        .with_endpoint("https://127.0.0.1:9")
        .with_access_key_id("AKIDEXAMPLE")
        .with_secret_access_key("secret")
        .with_retry(object_store_no_retries())
        .build()
        .unwrap();
    let storage = Storage::s3(s3, None);
    let result = storage.head(&Key::new("a").unwrap()).await;
    assert!(matches!(result, Err(Error::Store(_))), "{result:?}");
}

fn object_store_no_retries() -> axa_storage_with_apache_arrow_and_aws::object_store::RetryConfig {
    axa_storage_with_apache_arrow_and_aws::object_store::RetryConfig {
        max_retries: 0,
        ..Default::default()
    }
}

/// The S3-compatible endpoint, `http://KEY:SECRET@host:port/bucket`, whose bucket exists.
fn s3_endpoint() -> (String, String, String, String) {
    let url = std::env::var("AXA_TEST_S3_URL").expect("AXA_TEST_S3_URL");
    let (scheme, rest) = url.split_once("://").expect("a scheme");
    let (credentials, rest) = rest.split_once('@').expect("credentials");
    let (key_id, secret) = credentials.split_once(':').expect("key id and secret");
    let (host, bucket) = rest.split_once('/').expect("a bucket");
    (
        format!("{scheme}://{host}"),
        bucket.trim_end_matches('/').to_string(),
        key_id.to_string(),
        secret.to_string(),
    )
}

fn s3_store(prefix: Option<&Key>) -> Storage {
    install_provider();
    let (endpoint, bucket, key_id, secret) = s3_endpoint();
    let s3 = AmazonS3Builder::new()
        .with_endpoint(endpoint)
        .with_allow_http(true)
        .with_bucket_name(bucket)
        .with_region("us-east-1")
        .with_access_key_id(key_id)
        .with_secret_access_key(secret)
        .with_retry(object_store_no_retries())
        .build()
        .unwrap();
    Storage::s3(s3, prefix)
}

#[tokio::test]
#[ignore = "needs AXA_TEST_S3_URL, an S3-compatible endpoint and bucket"]
async fn s3_round_trip_under_a_prefix_and_through_signed_urls() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let prefix = Key::new(format!("sto-{}-{nanos}", std::process::id())).unwrap();
    let storage = s3_store(Some(&prefix));
    let bucket = s3_store(None);
    let key = Key::new("avatars/42.png").unwrap();
    let full = Key::new(format!("{}/avatars/42.png", prefix.as_str())).unwrap();
    let client = reqwest::Client::new();

    // STO-5: a client writes through a signed URL, and the store reads it back.
    let put = storage
        .presigned_put(&key, Duration::from_mins(5))
        .await
        .unwrap();
    assert!(
        put.contains(&format!("/{}/avatars/42.png?", prefix.as_str())),
        "{put}"
    );
    let sent = client
        .put(&put)
        .body(&b"sent through a signed url"[..])
        .send()
        .await
        .unwrap();
    assert!(sent.status().is_success(), "{}", sent.status());
    assert_eq!(
        storage.get_limited(&key, 100).await.unwrap().as_deref(),
        Some(&b"sent through a signed url"[..])
    );
    assert_eq!(
        bucket.head(&full).await.unwrap().map(|meta| meta.size),
        Some(25),
        "under the prefix in the bucket"
    );

    // STO-3 on S3: replace, read with a limit, and the signed GET sees the new bytes.
    storage
        .put(&key, Bytes::from_static(b"twelve bytes"))
        .await
        .unwrap();
    assert!(matches!(
        storage.get_limited(&key, 11).await,
        Err(Error::TooLarge { size: 12 })
    ));
    let get = storage
        .presigned_get(&key, Duration::from_mins(5))
        .await
        .unwrap();
    let read = client.get(&get).send().await.unwrap();
    assert!(read.status().is_success(), "{}", read.status());
    assert_eq!(&read.bytes().await.unwrap()[..], b"twelve bytes");

    // A signed URL is for one object: another key under it is refused.
    let other = get.replace("/avatars/42.png?", "/avatars/43.png?");
    let refused = client.get(&other).send().await.unwrap();
    assert!(refused.status().is_client_error(), "{}", refused.status());

    // Clean up, and a missing object is no error.
    storage.delete(&key).await.unwrap();
    assert_eq!(storage.head(&key).await.unwrap(), None);
    assert_eq!(bucket.head(&full).await.unwrap(), None);
    storage.delete(&key).await.unwrap();
    let gone = client.get(&get).send().await.unwrap();
    assert_eq!(gone.status(), reqwest::StatusCode::NOT_FOUND);
}
