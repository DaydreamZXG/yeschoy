use super::*;
use reqwest::{header::HeaderMap, StatusCode, Url};

/// 测试里的每个 HTTP 客户端都从这里来。
///
/// 这些测试全部打本机 127.0.0.1 上的假服务器。reqwest 默认会读系统代理，
/// 开着代理的开发机（macOS 上 `scutil --proxy` 里 HTTPEnable=1 的那种）
/// 就会把这些请求转给代理，`resolve()` 的覆盖对走代理的请求根本不生效 ——
/// 于是 3 个测试在本地红、在 CI 绿，看着像是断点续传或镜像路由坏了，其实
/// 一个字节都没到假服务器。生产代码里直连客户端本来就是 `no_proxy()`
/// （见 `download::build_client`），这里只是让夹具也如此。
fn local_client() -> reqwest::ClientBuilder {
    reqwest::Client::builder().no_proxy()
}

fn request() -> InstallRequest {
    InstallRequest {
        request_id: "fixture-1".into(),
        tool_id: "claude_desktop".into(),
        action: "start".into(),
        job_id: String::new(),
        intent: None,
    }
}
fn intent() -> Intent {
    Intent {
        line_id: "mainland_optimized".into(),
        model_id: "model-a".into(),
        billing_group: "default".into(),
        models: vec![ModelBinding {
            model_id: "model-a".into(),
            billing_group: "default".into(),
        }],
    }
}
fn fixture() -> (
    AppInstallationState,
    Worker,
    shutdown_coordinator::ShutdownCoordinator,
) {
    let state = AppInstallationState::default();
    let coordinator = shutdown_coordinator::ShutdownCoordinator::default();
    let (sender, receiver) = watch::channel(false);
    let mut progress = InstallProjection::idle(&request());
    progress.job_id = "native-job".into();
    progress.phase = "checking";
    progress.can_cancel = true;
    *state.0.lock().unwrap() = Some(Job {
        progress,
        start_request_id: "fixture-1".into(),
        cancel: sender,
        consent: None,
        package: None,
        operating: true,
    });
    let worker = Worker {
        state: state.clone(),
        id: "native-job".into(),
        cancel: receiver,
        permit: coordinator.admit_operation().unwrap(),
    };
    (state, worker, coordinator)
}

#[test]
fn installer_catalog_is_closed_and_architecture_specific() {
    for arch in ["x64", "arm64"] {
        for tool in ["codex_desktop", "claude_desktop"] {
            let source = catalog::source(tool, "windows", arch).unwrap();
            assert_eq!(catalog::mode(tool, "windows", arch), "system_assisted");
            assert_eq!(source.architecture, arch);
            assert!(catalog::allowed_url(
                source,
                &Url::parse(source.url).unwrap()
            ));
            for bad in [
                "http://persistent.oaistatic.com/codex-app-prod/Codex.dmg",
                "https://example.com/test.msix",
                "https://persistent.oaistatic.com.evil.example/codex-app-prod/test.msix",
                "https://user:pass@downloads.claude.ai/releases/test.msix",
                "https://127.0.0.1/test.msix",
            ] {
                assert!(!catalog::allowed_url(source, &Url::parse(bad).unwrap()));
            }
        }
    }
    assert!(catalog::source("codex_desktop", "macos", "x64").is_none());
    // 命令行工具由客户端自己下载官方文件装好；其余只能带去官方页面。
    for tool in ["claude_code", "opencode", "pi", "cursorpp"] {
        for os in ["macos", "windows", "linux"] {
            assert_eq!(catalog::mode(tool, os, "x64"), "automatic");
            assert!(catalog::source(tool, os, "x64").is_none());
        }
        assert_eq!(catalog::mode(tool, "macos", "unknown"), "guided");
    }
    assert_eq!(
        catalog::guide_for("cursorpp", "macos", "arm64"),
        Some("https://github.com/CometixSpace/CCursor")
    );
    for tool in ["dsh_web", "dsh_desktop", "workbuddy"] {
        assert_eq!(catalog::mode(tool, "macos", "x64"), "guided");
    }
    assert!(catalog::guide("arbitrary").is_none());
    assert_eq!(
        catalog::guide_for("opencode", "macos", "arm64"),
        Some("https://opencode.ai/download")
    );
    assert_eq!(
        catalog::guide_for("pi", "macos", "arm64"),
        Some(
            "https://github.com/earendil-works/pi/releases/latest/download/pi-darwin-arm64.tar.gz"
        )
    );
    assert_eq!(
        catalog::guide_for("dsh_desktop", "windows", "x64"),
        Some("https://download.deepseek.com/desktop/dsh-latest-windows-x64.exe")
    );
    assert_eq!(
        catalog::guide_for("claude_code", "linux", "x64"),
        Some("https://claude.com/download")
    );
    assert!(serde_json::from_value::<InstallRequest>(serde_json::json!({"requestId":"x","toolId":"pi","action":"start","jobId":"","url":"https://evil.example"})).is_err());
}

#[test]
fn installer_mac_identity_and_destination_conflicts_never_fake_presence() {
    let root = cache::unique_dir(&std::env::temp_dir()).unwrap();
    let source = catalog::source("codex_desktop", "macos", "arm64").unwrap();
    let chatgpt = root.join("ChatGPT.app");
    std::fs::create_dir(&chatgpt).unwrap();
    // Canonical discovery rejects ordinary ChatGPT's non-Codex bundle ID.
    // Merely having that bundle beside the destination must not stop Codex.
    assert_eq!(
        platform::mac_destination_presence(source, &root, false),
        Ok(false)
    );
    // Canonical discovery also recognizes genuine Codex renamed ChatGPT.app.
    assert_eq!(
        platform::mac_destination_presence(source, &root, true),
        Ok(true)
    );
    let destination = root.join("Codex.app");
    cache::write(&destination, b"unrelated user file").unwrap();
    assert_eq!(
        platform::mac_destination_presence(source, &root, false),
        Err("installation_location_conflict")
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"unrelated user file");
    std::fs::remove_file(&destination).unwrap();
    std::fs::create_dir(&destination).unwrap();
    assert_eq!(
        platform::mac_destination_presence(source, &root, false),
        Err("installation_location_conflict")
    );
    std::fs::remove_dir(&destination).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("missing"), &destination).unwrap();
        assert_eq!(
            platform::mac_destination_presence(source, &root, false),
            Err("installation_location_conflict")
        );
        assert!(std::fs::symlink_metadata(&destination)
            .unwrap()
            .file_type()
            .is_symlink());
    }
    let (state, worker, _) = fixture();
    worker.finish(Err("installation_location_conflict"));
    assert_eq!(state.read(&request()).phase, "failed");
    assert_eq!(state.read(&request()).disposition, "none");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn installer_download_validates_exact_ranges_and_strong_replay() {
    let mut h = HeaderMap::new();
    h.insert("content-type", "application/octet-stream".parse().unwrap());
    h.insert("content-length", "60".parse().unwrap());
    h.insert("content-range", "bytes 40-99/100".parse().unwrap());
    assert_eq!(
        download::response_size(&h, StatusCode::PARTIAL_CONTENT, 40, 100),
        Ok(100)
    );
    assert!(download::response_size(&h, StatusCode::PARTIAL_CONTENT, 41, 100).is_err());
    assert_eq!(download::response_size(&h, StatusCode::OK, 0, 100), Ok(60));
    h.insert("content-type", "text/html".parse().unwrap());
    assert!(download::response_size(&h, StatusCode::OK, 0, 100).is_err());
    assert!(download::strong_etag("\"original\""));
    for bad in ["", "W/\"weak\"", "\"bad\nvalue\"", "\"embedded\"quote\""] {
        assert!(!download::strong_etag(bad));
    }
}

#[test]
fn installer_consent_is_exact_one_use_and_never_existing_or_ambiguous() {
    let (state, worker, _) = fixture();
    let account = AccountV2State::default();
    let epoch = native_session_epoch(&account).unwrap();
    let choice = intent();
    assert!(choice.valid());
    worker.update(|j| {
        j.progress.phase = "installed";
        j.progress.disposition = "created";
        j.progress.installation_id = "exact-target".into();
        j.consent = Some(Consent {
            intent: choice.clone(),
            epoch,
        });
    });
    assert!(state
        .claim(
            "native-job",
            "claude_desktop",
            "wrong-target",
            &choice,
            &account
        )
        .is_err());
    assert!(state
        .claim(
            "native-job",
            "claude_desktop",
            "exact-target",
            &choice,
            &account
        )
        .is_err());
    worker.update(|j| {
        j.consent = Some(Consent {
            intent: choice.clone(),
            epoch,
        })
    });
    assert!(state
        .claim(
            "native-job",
            "claude_desktop",
            "exact-target",
            &choice,
            &account
        )
        .is_ok());
    assert!(state
        .claim(
            "native-job",
            "claude_desktop",
            "exact-target",
            &choice,
            &account
        )
        .is_err());
    for disposition in ["existing", "unconfirmed"] {
        worker.update(|j| {
            j.progress.disposition = disposition;
            j.consent = Some(Consent {
                intent: choice.clone(),
                epoch,
            });
        });
        assert!(state
            .claim(
                "native-job",
                "claude_desktop",
                "exact-target",
                &choice,
                &account
            )
            .is_err());
    }
    let mut changed = choice;
    changed.models.push(ModelBinding {
        model_id: "model-a".into(),
        billing_group: "other".into(),
    });
    assert!(!changed.valid());
}

#[test]
fn installer_progress_survives_observation_without_relaunch_or_fake_connection() {
    let (state, worker, coordinator) = fixture();
    worker.phase("awaiting_system_confirmation", false);
    assert!(state.read(&request()).active());
    assert_eq!(state.read(&request()).phase, "awaiting_system_confirmation");
    assert_eq!(state.read(&request()).disposition, "none");
    worker.finish(Err("installation_not_detected"));
    assert_eq!(state.read(&request()).phase, "awaiting_system_confirmation");
    assert!(!state.0.lock().unwrap().as_ref().unwrap().operating);
    drop(worker); // Windows handoff does not retain a background admission.
    assert!(coordinator.request_shutdown());
}

/// 装到系统安装窗口那一步就关掉了接入屏，之后在那边装完：这条旧任务没人再来
/// 收，不能让别的应用因此问不到自己能怎么装、也开始不了。
#[test]
fn installer_left_at_the_system_window_does_not_block_another_app() {
    let (state, worker, _coordinator) = fixture();
    let other = InstallRequest {
        request_id: "other-1".into(),
        tool_id: "codex_desktop".into(),
        ..request()
    };
    assert_eq!(state.read(&other).tool_id, "claude_desktop");
    worker.phase("awaiting_system_confirmation", false);
    worker.finish(Err("installation_not_detected"));
    let seen = state.read(&other);
    assert_eq!(
        (seen.tool_id.as_str(), seen.phase),
        ("codex_desktop", "idle")
    );
    let guard = state.0.lock().unwrap();
    let job = guard.as_ref().unwrap();
    assert!(!job.blocks_start("other-1", "codex_desktop"));
    assert!(job.blocks_start("again-1", "claude_desktop"));
}

#[tokio::test]
async fn installer_cancel_and_shutdown_never_drop_an_owned_mutation() {
    let (state, worker, coordinator) = fixture();
    coordinator.request_shutdown();
    assert_eq!(worker.check_cancelled(), Err("cancelled"));
    worker.phase("installing", false);
    assert_eq!(
        coordinator
            .wait_quiescent(tokio::time::Instant::now())
            .await,
        shutdown_coordinator::DrainOutcome::FinishingOperation
    );
    // Cancellation signals ownership; the permit is retained until finish.
    worker.finish(Err("installation_failed"));
    assert_eq!(state.read(&request()).phase, "failed");
    drop(worker);
    assert_eq!(
        coordinator
            .wait_quiescent(tokio::time::Instant::now())
            .await,
        shutdown_coordinator::DrainOutcome::Quiescent
    );
    let (_, before, coordinator) = fixture();
    before.update(|j| {
        j.cancel.send_replace(true);
    });
    assert_eq!(before.check_cancelled(), Err("cancelled"));
    before.finish(Err("cancelled"));
    drop(before);
    assert!(coordinator.request_shutdown());
}

#[cfg(target_os = "macos")]
#[test]
fn installer_exclusive_destination_and_cache_links_preserve_existing_bytes() {
    let parent = std::env::temp_dir();
    let root = cache::unique_dir(&parent).unwrap();
    let original = root.join("original");
    let candidate = root.join("candidate");
    cache::write(&original, b"keep me").unwrap();
    cache::write(&candidate, b"new app").unwrap();
    assert_eq!(
        platform::publish_exclusive(&candidate, &original),
        Err("installation_location_conflict")
    );
    assert_eq!(std::fs::read(&original).unwrap(), b"keep me");
    let link = root.join("link");
    std::os::unix::fs::symlink(&original, &link).unwrap();
    assert!(cache::open(&link, false).is_err());
    assert_eq!(std::fs::read(&original).unwrap(), b"keep me");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn installer_windows_handoff_does_not_silently_deploy_or_change_trust() {
    let source = include_str!("windows.ps1");
    for forbidden in [
        "Add-AppxPackage",
        "AllowUnsigned",
        "Set-ExecutionPolicy",
        "Import-Certificate",
        "ForceApplicationShutdown",
    ] {
        assert!(!source.contains(forbidden));
    }
    let observation: platform::WindowsObservation =
        serde_json::from_str(r#"{"present":false,"path":""}"#).unwrap();
    assert!(!observation.present);
    assert!(observation.path.is_empty());
    assert!(observation.reason.is_empty());
    assert!(serde_json::from_str::<platform::WindowsObservation>(
        r#"{"present":true,"path":"C:\\fake","secret":"bad"}"#
    )
    .is_err());
}

#[test]
fn installer_consent_rejects_changed_full_intent_and_expired_epoch() {
    let (state, worker, _) = fixture();
    let epoch = native_session_epoch(&AccountV2State::default()).unwrap();
    let mut variants = vec![intent(); 4];
    variants[0].line_id = "global_accelerated".into();
    variants[1].billing_group = "other".into();
    variants[2].models.push(ModelBinding {
        model_id: "model-b".into(),
        billing_group: "default".into(),
    });
    variants[3].model_id = "model-b".into();
    for choice in variants {
        worker.update(|j| {
            j.progress.phase = "installed";
            j.progress.disposition = "confirmed";
            j.progress.installation_id = "exact".into();
            j.consent = Some(Consent {
                intent: intent(),
                epoch,
            });
        });
        assert!(state
            .claim_checked(
                "native-job",
                "claude_desktop",
                "exact",
                &choice,
                |_| panic!("mismatched intent must not reach epoch validation")
            )
            .is_err());
        assert!(state.0.lock().unwrap().as_ref().unwrap().consent.is_none());
    }
    worker.update(|j| {
        j.consent = Some(Consent {
            intent: intent(),
            epoch,
        })
    });
    assert!(state
        .claim_checked("native-job", "claude_desktop", "exact", &intent(), |_| Err(
            "installation_confirmation_required"
        ))
        .is_err());
    assert!(state
        .claim_checked("native-job", "claude_desktop", "exact", &intent(), |_| Ok(
            ()
        ))
        .is_err());
}

#[tokio::test]
async fn installer_handoff_dismissal_revokes_consent_and_worker_failure_releases_admission() {
    let (state, worker, coordinator) = fixture();
    let epoch = native_session_epoch(&AccountV2State::default()).unwrap();
    worker.update(|j| {
        j.progress.phase = "awaiting_system_confirmation";
        j.progress.can_cancel = false;
        j.consent = Some(Consent {
            intent: intent(),
            epoch,
        });
        assert!(j.blocks_start("different-click", &j.progress.tool_id));
        assert!(j.holds("some_other_app"));
        j.cancel_guidance();
        assert!(j.consent.is_none());
        assert!(j.operating);
        assert!(!*j.cancel.borrow());
        j.operating = false;
        j.cancel_guidance();
        assert_eq!(j.progress.phase, "cancelled");
        assert!(!j.blocks_start("new-click", &j.progress.tool_id));
        assert!(j.blocks_start("fixture-1", &j.progress.tool_id));
    });
    drop(worker);
    coordinator.request_shutdown();
    assert_eq!(
        coordinator
            .wait_quiescent(tokio::time::Instant::now())
            .await,
        shutdown_coordinator::DrainOutcome::Quiescent
    );
    assert_eq!(
        state.read(&request()).reason_code,
        "system_handoff_dismissed"
    );
    let (state, worker, coordinator) = fixture();
    worker.launch(
        catalog::source("codex_desktop", "windows", "x64").unwrap(),
        Work::FailedWorker,
    );
    tokio::time::timeout(Duration::from_secs(1), async {
        while state.read(&request()).phase != "failed" {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!state.0.lock().unwrap().as_ref().unwrap().operating);
    coordinator.request_shutdown();
    assert_eq!(
        coordinator
            .wait_quiescent(tokio::time::Instant::now())
            .await,
        shutdown_coordinator::DrainOutcome::Quiescent
    );
}

#[cfg(target_os = "macos")]
#[test]
fn installer_windows_exact_manifest_target_and_immutable_handoff() {
    use yeschoy_tools::desktop_app_discovery_core::{
        DesktopLaunchTarget, WindowsPackageApplication,
    };
    let root = cache::unique_dir(&std::env::temp_dir()).unwrap();
    let package = root.join("package");
    cache::directory(&package).unwrap();
    let exe = package.join("Codex.exe");
    cache::write(&exe, b"test executable").unwrap();
    cache::write(&package.join("AppxManifest.xml"), br#"<Package><Applications><Application Id="App" Executable="Codex.exe"/></Applications></Package>"#).unwrap();
    let codex = crate::tool_adapters::desktop_spec("codex_desktop").unwrap();
    let identity = WindowsPackageApplication::from_installed_package(
        codex,
        "OpenAI.Codex_1.2.3.4_x64__abcdefghijklm",
        "OpenAI.Codex_abcdefghijklm",
        "OpenAI.Codex_abcdefghijklm!App",
    )
    .unwrap();
    let good = vec![(
        exe.clone(),
        DesktopLaunchTarget::WindowsPackage(identity.clone()),
    )];
    assert_eq!(
        platform::confirmed_executable("codex_desktop", &package, &good).unwrap(),
        std::fs::canonicalize(&exe).unwrap()
    );
    assert!(platform::confirmed_executable(
        "codex_desktop",
        &package,
        &[(
            exe.clone(),
            DesktopLaunchTarget::WindowsExecutable(exe.clone())
        )]
    )
    .is_err());
    let mut duplicate = good.clone();
    duplicate.extend(good);
    assert!(platform::confirmed_executable("codex_desktop", &package, &duplicate).is_err());
    let download = root.join("installer.msix");
    cache::write(&download, b"version one").unwrap();
    let first_hash = cache::digest(&download).unwrap();
    let opened = cache::handoff_package(&root, &download, &first_hash).unwrap();
    cache::write(&download, b"version two").unwrap();
    // A crashed pending copy cannot occupy the immutable final hash key.
    cache::write(&root.join("handoff.pending"), b"partial").unwrap();
    let next =
        cache::handoff_package(&root, &download, &cache::digest(&download).unwrap()).unwrap();
    assert_ne!(opened, next);
    assert_eq!(std::fs::read(opened).unwrap(), b"version one");
    assert_eq!(std::fs::read(next).unwrap(), b"version two");
    let link = root.join("hardlink");
    std::fs::hard_link(&download, &link).unwrap();
    assert!(cache::open(&link, false).is_err());
    assert_eq!(std::fs::read(download).unwrap(), b"version two");
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn installer_real_http_interruption_resumes_only_matching_bytes() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for index in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0u8; 1];
                socket.read_exact(&mut byte).await.unwrap();
                request.push(byte[0]);
                assert!(request.len() < 8192);
            }
            requests.push(String::from_utf8(request).unwrap());
            if index == 0 {
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 100\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n").await.unwrap();
                socket.write_all(&[b'a'; 40]).await.unwrap();
                socket.flush().await.unwrap();
                tokio::time::sleep(Duration::from_millis(40)).await;
            } else {
                socket.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nContent-Length: 60\r\nContent-Range: bytes 40-99/100\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n").await.unwrap();
                socket.write_all(&[b'b'; 60]).await.unwrap();
            }
        }
        requests
    });
    let source = catalog::Source {
        url: Box::leak(format!("http://{address}/package.msix").into_boxed_str()),
        ..catalog::source("codex_desktop", "windows", "x64").unwrap()
    };
    let root = cache::unique_dir(&std::env::temp_dir()).unwrap();
    let (_, worker, _) = fixture();
    let client = local_client()
        .read_timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let result = download::fetch_with_client(&worker, source, &root, &client, |_, u| {
        u.host_str() == Some("127.0.0.1")
    })
    .await
    .unwrap();
    let requests = server.await.unwrap();
    assert!(requests[1].contains("range: bytes=40-"));
    assert!(requests[1].contains("if-range: \"v1\""));
    assert_eq!(
        std::fs::read(&result.0).unwrap(),
        [vec![b'a'; 40], vec![b'b'; 60]].concat()
    );
    assert_eq!(result.1, cache::digest(&result.0).unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn installer_stalled_download_cancels_without_waiting_for_server() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (ready, started) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 4096];
        let received = socket.read(&mut buffer).await.unwrap();
        assert!(received > 0);
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 100\r\nETag: \"v1\"\r\n\r\n").await.unwrap();
        let _ = ready.send(());
        std::future::pending::<()>().await;
    });
    let root = cache::unique_dir(&std::env::temp_dir()).unwrap();
    let (state, worker, coordinator) = fixture();
    let source = catalog::Source {
        url: Box::leak(format!("http://{address}/package.msix").into_boxed_str()),
        ..catalog::source("codex_desktop", "windows", "x64").unwrap()
    };
    let copy = root.clone();
    let task = tokio::spawn(async move {
        let client = local_client().build().unwrap();
        let result = worker
            .cancellable_download(download::fetch_with_client(
                &worker,
                source,
                &copy,
                &client,
                |_, u| u.host_str() == Some("127.0.0.1"),
            ))
            .await;
        worker.finish(result.map(|_| ()));
    });
    started.await.unwrap();
    coordinator.request_shutdown();
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.read(&request()).phase, "cancelled");
    assert_eq!(
        coordinator
            .wait_quiescent(tokio::time::Instant::now())
            .await,
        shutdown_coordinator::DrainOutcome::Quiescent
    );
    server.abort();
    let _ = server.await;
    std::fs::remove_dir_all(root).unwrap();
}

async fn installer_http_fixture(
    bodies: Vec<Vec<u8>>,
) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for body in bodies {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).await.unwrap();
                request.push(byte[0]);
                assert!(request.len() < 8192);
            }
            requests.push(String::from_utf8(request).unwrap());
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nETag: \"same\"\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
            socket.write_all(&body).await.unwrap();
        }
        requests
    });
    (base, server)
}

#[tokio::test]
async fn installer_mirror_hash_failure_falls_back_to_official_without_credentials() {
    let (base, server) = installer_http_fixture(vec![vec![b'a'; 100], vec![b'b'; 100]]).await;
    let source = catalog::source("codex_desktop", "windows", "x64").unwrap();
    let root = cache::unique_dir(&std::env::temp_dir()).unwrap();
    let (state, worker, _) = fixture();
    let client = local_client()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let target = origins::Resolved {
        url: format!("{base}/mirror"),
        sha256: "0".repeat(64),
        size: 100,
        mirror: true,
    };
    let official = origins::Resolved::official(&format!("{base}/official"));
    let result = download::fetch_from_sources(
        &worker,
        source,
        &root,
        &client,
        None,
        Some(target),
        async { Ok(official) },
        |_, u| u.host_str() == Some("127.0.0.1"),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&result.0).unwrap(), vec![b'b'; 100]);
    assert_eq!(state.read(&request()).source, "official");
    let requests = server.await.unwrap();
    assert!(requests[0].starts_with("GET /mirror"));
    assert!(requests[1].starts_with("GET /official"));
    assert!(!requests[1].contains("range:"));
    assert!(requests
        .iter()
        .all(|r| !r.contains("authorization:") && !r.contains("cookie:")));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn installer_good_mirror_never_contacts_blocked_official_feed() {
    let body = vec![b'z'; 100];
    let (base, server) = installer_http_fixture(vec![body.clone()]).await;
    let source = catalog::source("claude_desktop", "macos", "x64").unwrap();
    let root = cache::unique_dir(&std::env::temp_dir()).unwrap();
    cache::write(&root.join("hash-fixture"), &body).unwrap();
    let hash = cache::digest(&root.join("hash-fixture")).unwrap();
    let (state, worker, _) = fixture();
    let client = local_client()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let target = origins::Resolved {
        url: format!("{base}/mirror.zip"),
        sha256: hash.clone(),
        size: 100,
        mirror: true,
    };
    let result = download::fetch_from_sources(
        &worker,
        source,
        &root,
        &client,
        None,
        Some(target),
        async { panic!("usable mirror must not resolve the official feed") },
        |_, _| false,
    )
    .await
    .unwrap();
    assert_eq!(result.1, hash);
    assert_eq!(state.read(&request()).source, "mirror");
    assert_eq!(server.await.unwrap().len(), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn installer_public_mirror_failure_uses_direct_route_before_official() {
    let body = vec![b'd'; 100];
    let (base, server) = installer_http_fixture(vec![body.clone()]).await;
    let address: std::net::SocketAddr = base.trim_start_matches("http://").parse().unwrap();
    let source = catalog::source("codex_desktop", "windows", "x64").unwrap();
    let root = cache::unique_dir(&std::env::temp_dir()).unwrap();
    cache::write(&root.join("hash-fixture"), &body).unwrap();
    let hash = cache::digest(&root.join("hash-fixture")).unwrap();
    let (state, worker, _) = fixture();
    let public = local_client()
        .redirect(reqwest::redirect::Policy::none())
        .resolve("mirror.test", "127.0.0.1:1".parse().unwrap())
        .build()
        .unwrap();
    let direct = local_client()
        .redirect(reqwest::redirect::Policy::none())
        .resolve("mirror.test", address)
        .build()
        .unwrap();
    let target = origins::Resolved {
        url: "http://mirror.test/package.msix".into(),
        sha256: hash.clone(),
        size: 100,
        mirror: true,
    };
    let result = download::fetch_from_sources(
        &worker,
        source,
        &root,
        &public,
        Some(&direct),
        Some(target),
        async { panic!("the direct mirror succeeded; official must stay lazy") },
        |_, _| false,
    )
    .await
    .unwrap();
    assert_eq!(result.1, hash);
    assert_eq!(state.read(&request()).source, "mirror");
    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("GET /package.msix"));
    assert!(requests
        .iter()
        .all(|r| !r.to_ascii_lowercase().contains("authorization:")
            && !r.to_ascii_lowercase().contains("cookie:")));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn installer_resume_is_bound_to_artifact_not_merely_etag() {
    let (base, server) = installer_http_fixture(vec![vec![b'b'; 100]]).await;
    let source = catalog::source("codex_desktop", "windows", "x64").unwrap();
    let root = cache::unique_dir(&std::env::temp_dir()).unwrap();
    cache::write(&root.join("installer.msix"), &[b'a'; 40]).unwrap();
    cache::write(&root.join("download.json"), &serde_json::to_vec(&serde_json::json!({"etag":"\"same\"","total":100,"sha256":"","artifact_url":format!("{base}/previous"),"expected_sha256":"","expected_size":0})).unwrap()).unwrap();
    let (_, worker, _) = fixture();
    let client = local_client().build().unwrap();
    let target = origins::Resolved::official(&format!("{base}/new"));
    let result = download::fetch_resolved(
        &worker,
        source,
        &root,
        &client,
        |_, u| u.host_str() == Some("127.0.0.1"),
        &target,
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(result.0).unwrap(), vec![b'b'; 100]);
    assert!(!server.await.unwrap()[0].contains("range:"));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn installer_claude_zip_redirect_cannot_change_the_feed_release() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            socket.read_exact(&mut byte).await.unwrap();
            request.push(byte[0]);
        }
        socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /releases/darwin/universal/1.0/Claude-old.zip\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        // There must not be a second request to the now unselected release.
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    });
    let source = catalog::source("claude_desktop", "macos", "x64").unwrap();
    let root = cache::unique_dir(&std::env::temp_dir()).unwrap();
    let (_, worker, _) = fixture();
    let target = origins::Resolved::official(&format!(
        "{base}/releases/darwin/universal/2.0/Claude-current.zip"
    ));
    let client = local_client()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    assert_eq!(
        download::fetch_resolved(
            &worker,
            source,
            &root,
            &client,
            |_, u| u.host_str() == Some("127.0.0.1"),
            &target
        )
        .await,
        Err("invalid_source")
    );
    server.await.unwrap();
    assert!(!root.join("installer.zip").exists());
    std::fs::remove_dir_all(root).unwrap();
}

async fn installer_redirect_generation_case(partial: bool) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/resolver", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for index in 0..4 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).await.unwrap();
                request.push(byte[0]);
            }
            requests.push(String::from_utf8(request).unwrap());
            if index % 2 == 0 {
                socket.write_all(format!("HTTP/1.1 302 Found\r\nLocation: /v{}.msix\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", index / 2 + 1).as_bytes()).await.unwrap();
            } else {
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 100\r\nETag: \"same\"\r\nConnection: close\r\n\r\n").await.unwrap();
                let bytes = vec![
                    if index == 1 { b'a' } else { b'b' };
                    if partial && index == 1 { 40 } else { 100 }
                ];
                socket.write_all(&bytes).await.unwrap();
                socket.flush().await.unwrap();
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        }
        requests
    });
    let source = catalog::source("claude_desktop", "windows", "x64").unwrap();
    let root = cache::unique_dir(&std::env::temp_dir()).unwrap();
    let (_, worker, _) = fixture();
    let client = local_client()
        .redirect(reqwest::redirect::Policy::none())
        .read_timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let target = origins::Resolved::official(&url);
    let first = download::fetch_resolved(
        &worker,
        source,
        &root,
        &client,
        |_, u| u.host_str() == Some("127.0.0.1"),
        &target,
    )
    .await
    .unwrap();
    if partial {
        assert_eq!(std::fs::read(first.0).unwrap(), vec![b'b'; 100]);
    } else {
        assert_eq!(std::fs::read(first.0).unwrap(), vec![b'a'; 100]);
        let next = download::fetch_resolved(
            &worker,
            source,
            &root,
            &client,
            |_, u| u.host_str() == Some("127.0.0.1"),
            &target,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(next.0).unwrap(), vec![b'b'; 100]);
    }
    let requests = server.await.unwrap();
    assert!(requests[3].starts_with("GET /v2.msix"));
    assert!(requests.iter().all(|r| !r.contains("range:")));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn installer_redirect_cache_never_reuses_another_resource_etag() {
    installer_redirect_generation_case(false).await;
}

#[tokio::test]
async fn installer_redirect_resume_never_appends_another_resource_etag() {
    installer_redirect_generation_case(true).await;
}

mod cli_tools {
    use super::super::{catalog, cli};
    use reqwest::Url;
    #[cfg(unix)]
    use std::io::Write;
    use std::{fs, path::Path};

    fn source(tool: &str, os: &str) -> catalog::Source {
        catalog::cli_source(tool, os, "x64").unwrap()
    }
    fn temp(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "yeschoy-cli-{}-{name}-{}",
            std::process::id(),
            super::super::new_id().unwrap()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }
    // 解包只在 unix 上测（要看可执行位），这两个帮手也只在那边用。
    #[cfg(unix)]
    fn tgz(path: &Path, build: impl FnOnce(&mut tar::Builder<flate2::write::GzEncoder<fs::File>>)) {
        let encoder =
            flate2::write::GzEncoder::new(fs::File::create(path).unwrap(), Default::default());
        let mut builder = tar::Builder::new(encoder);
        build(&mut builder);
        builder.into_inner().unwrap().finish().unwrap();
    }
    #[cfg(unix)]
    fn file(builder: &mut tar::Builder<impl Write>, name: &str, body: &[u8], mode: u32) {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(mode);
        header.set_cksum();
        builder.append_data(&mut header, name, body).unwrap();
    }

    #[test]
    fn only_official_release_hosts_are_reachable() {
        let allowed = |tool: &str, url: &str| {
            cli::allowed_url(source(tool, "macos"), &Url::parse(url).unwrap())
        };
        assert!(allowed(
            "claude_code",
            "https://downloads.claude.ai/claude-code-releases/2.1.330/darwin-x64/claude"
        ));
        assert!(allowed(
            "pi",
            "https://github.com/earendil-works/pi/releases/download/v1.6.0/SHA256SUMS"
        ));
        assert!(allowed(
            "pi",
            "https://release-assets.githubusercontent.com/github-production-release-asset/1/a?sig=x"
        ));
        assert!(allowed(
            "opencode",
            "https://registry.npmjs.org/@opencode/cli-linux-x64/-/cli-linux-x64-2.3.2.tgz"
        ));
        assert!(allowed(
            "opencode",
            "https://registry.npmjs.org/@opencode-ai/cli-linux-x64/-/cli-linux-x64-2.3.2.tgz"
        ));
        for (tool, url) in [
            (
                "claude_code",
                "http://downloads.claude.ai/claude-code-releases/latest",
            ),
            ("claude_code", "https://downloads.claude.ai/other/claude"),
            (
                "claude_code",
                "https://github.com/earendil-works/pi/releases/download/v1/x",
            ),
            (
                "claude_code",
                "https://release-assets.githubusercontent.com/github-production-release-asset/1/a",
            ),
            (
                "pi",
                "https://github.com/someone-else/pi/releases/download/v1/pi.tar.gz",
            ),
            (
                "pi",
                "https://github.com/earendil-works/pi/releases/download/../../x",
            ),
            (
                "pi",
                "https://user@github.com/earendil-works/pi/releases/download/v1/x",
            ),
            (
                "opencode",
                "https://registry.npmjs.org/left-pad/-/left-pad-1.0.0.tgz",
            ),
            (
                "opencode",
                "https://evil.example/@opencode/cli-linux-x64/-/cli-linux-x64-2.tgz",
            ),
            // 别人的包名前缀、别的包、1.x 的旧包名：都不是现在官方发的那个。
            (
                "opencode",
                "https://registry.npmjs.org/@someone/cli-linux-x64/-/cli-linux-x64-2.tgz",
            ),
            (
                "opencode",
                "https://registry.npmjs.org/@opencode/sdk/-/sdk-2.3.2.tgz",
            ),
            (
                "opencode",
                "https://registry.npmjs.org/opencode-linux-x64/-/opencode-linux-x64-1.tgz",
            ),
            (
                "pi",
                "https://registry.npmjs.org/@opencode/cli-linux-x64/-/cli-linux-x64-2.tgz",
            ),
        ] {
            assert!(!allowed(tool, url), "{url}");
        }
    }

    #[test]
    fn official_metadata_must_name_this_platform_and_a_real_checksum() {
        let sum = "a".repeat(64);
        let manifest = serde_json::json!({"version":"2.1.330","platforms":{
            "darwin-arm64":{"binary":"claude","checksum":sum,"size":10},
            "win32-x64":{"binary":"claude.exe","checksum":"short","size":10}}});
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let found = cli::parse_claude_manifest(&bytes, "2.1.330", "macos", "arm64").unwrap();
        assert_eq!(
            found.url,
            "https://downloads.claude.ai/claude-code-releases/2.1.330/darwin-arm64/claude"
        );
        assert_eq!((found.sha256.as_str(), found.size), (sum.as_str(), 10));
        // 版本对不上、这台电脑不在清单里、校验值不像校验值：都不装。
        assert!(cli::parse_claude_manifest(&bytes, "2.1.331", "macos", "arm64").is_err());
        assert!(cli::parse_claude_manifest(&bytes, "2.1.330", "linux", "x64").is_err());
        assert!(cli::parse_claude_manifest(&bytes, "2.1.330", "windows", "x64").is_err());

        let sums = format!("{sum}  pi-darwin-x64.tar.gz\nnot-a-sum  pi-linux-x64.tar.gz\n");
        assert_eq!(cli::parse_sums(&sums, "pi-darwin-x64.tar.gz").unwrap(), sum);
        assert!(cli::parse_sums(&sums, "pi-linux-x64.tar.gz").is_err());
        assert!(cli::parse_sums(&sums, "pi-windows-x64.zip").is_err());

        let integrity = format!("sha512-{}", "A".repeat(86) + "==");
        let package = |integrity: &str, tarball: &str| {
            serde_json::to_vec(
                &serde_json::json!({"name":"@opencode/cli-darwin-x64","version":"2.3.2",
                "dist":{"integrity":integrity,"tarball":tarball}}),
            )
            .unwrap()
        };
        let official =
            "https://registry.npmjs.org/@opencode/cli-darwin-x64/-/cli-darwin-x64-2.3.2.tgz";
        let found =
            cli::parse_npm_package(&package(&integrity, official), "@opencode/cli-darwin-x64")
                .unwrap();
        assert_eq!(found.target.url, official);
        assert!(cli::allowed_url(
            source("opencode", "macos"),
            &Url::parse(official).unwrap()
        ));
        // 没有 sha512、包名不对、文件不在官方仓库里：都不装。
        for bytes in [
            package("sha1-abc", official),
            package(&integrity, "https://evil.example/cli-darwin-x64-2.3.2.tgz"),
        ] {
            assert!(cli::parse_npm_package(&bytes, "@opencode/cli-darwin-x64").is_err());
        }
        assert!(
            cli::parse_npm_package(&package(&integrity, official), "@opencode/cli-linux-x64")
                .is_err()
        );
    }

    #[test]
    fn opencode_picks_the_build_this_processor_can_run() {
        // 标准版要 AVX2；没有的 x64 电脑装官方的 baseline 版，arm64 不受影响。
        let x64 = source("opencode", "windows");
        assert_eq!(
            cli::opencode_package(x64, "windows", true),
            "cli-windows-x64"
        );
        assert_eq!(
            cli::opencode_package(x64, "windows", false),
            "cli-windows-x64-baseline"
        );
        let arm = catalog::cli_source("opencode", "macos", "arm64").unwrap();
        assert_eq!(
            cli::opencode_package(arm, "macos", false),
            "cli-darwin-arm64"
        );
        assert!(cli::allowed_url(
            x64,
            &Url::parse(
                "https://registry.npmjs.org/@opencode/cli-windows-x64-baseline/-/cli-windows-x64-baseline-2.3.2.tgz"
            )
            .unwrap()
        ));
    }

    #[test]
    fn opencode_installs_the_release_the_official_channel_names() {
        // 官方安装脚本问的那个地址实际回的样子（2.3.2 时抄下来的）。
        let channel = |package: &str, version: &str| {
            serde_json::to_vec(&serde_json::json!({
                "channel":"latest","name":"cli","distribution":"npm","version":version,
                "metadata":{"package":package},"active":true,"minimum":false}))
            .unwrap()
        };
        assert_eq!(
            cli::parse_opencode_channel(&channel("@opencode/cli", "2.3.2")).unwrap(),
            ("@opencode", "2.3.2".to_owned())
        );
        assert_eq!(
            cli::parse_opencode_channel(&channel("@opencode-ai/cli", "2.0.0")).unwrap(),
            ("@opencode-ai", "2.0.0".to_owned())
        );
        // 别人的包、不像版本号的版本、不是 JSON：都不照着装。
        for bytes in [
            channel("@someone/cli", "2.3.2"),
            channel("@opencode/sdk", "2.3.2"),
            channel("opencode-ai", "2.3.2"),
            channel("@opencode/cli", "../2.3.2"),
            channel("@opencode/cli", ""),
            b"<html>".to_vec(),
        ] {
            assert!(cli::parse_opencode_channel(&bytes).is_err());
        }
    }

    #[test]
    fn files_already_in_the_tool_folder_survive_a_reinstall() {
        let root = temp("keep");
        let folder = root.join("claude_code");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("notes.txt"), b"mine").unwrap();
        let kept = |root: &Path| {
            fs::read_dir(root)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .find(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with(".replaced-claude_code-"))
                })
        };
        // 装不成（包是空的）：原来的文件原样留在原处。
        let empty = root.join("empty.bin");
        fs::write(&empty, b"").unwrap();
        assert_eq!(
            cli::install_at(&root, source("claude_code", "linux"), &empty),
            Err("invalid_download")
        );
        assert_eq!(fs::read(folder.join("notes.txt")).unwrap(), b"mine");
        assert!(kept(&root).is_none());
        // 装成了：原来的文件整个挪到旁边，没有删。
        let raw = root.join("claude.bin");
        fs::write(&raw, b"#!/bin/sh\n").unwrap();
        let program = cli::install_at(&root, source("claude_code", "linux"), &raw).unwrap();
        assert!(program.is_file());
        assert!(!folder.join("notes.txt").exists());
        let aside = kept(&root).expect("old files are kept beside the new install");
        assert_eq!(fs::read(aside.join("notes.txt")).unwrap(), b"mine");
        // 空目录不留痕迹。
        let bare = temp("bare");
        fs::create_dir_all(bare.join("claude_code")).unwrap();
        cli::install_at(&bare, source("claude_code", "linux"), &raw).unwrap();
        assert!(kept(&bare).is_none());
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(bare);
    }

    #[test]
    fn a_download_counts_only_when_it_matches_the_official_checksum() {
        use base64::Engine;
        use sha2::Digest;
        let root = temp("checksum");
        let file = root.join("package");
        fs::write(&file, b"official bytes").unwrap();
        let sha512 = base64::engine::general_purpose::STANDARD
            .encode(sha2::Sha512::digest(b"official bytes"));
        let found = |sha256: &str, sha512: &str| cli::Found {
            target: super::super::origins::Resolved {
                url: String::new(),
                sha256: sha256.into(),
                size: 0,
                mirror: false,
            },
            sha512: sha512.into(),
        };
        assert!(found("", &sha512).matches(&file, "ignored").unwrap());
        assert!(found("abc", "").matches(&file, "abc").unwrap());
        assert!(!found("abc", "").matches(&file, "abd").unwrap());
        // 官方没给校验值：不算数。
        assert!(!found("", "").matches(&file, "abc").unwrap());
        fs::write(&file, b"tampered bytes").unwrap();
        assert!(!found("", &sha512).matches(&file, "ignored").unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_verified_package_lands_in_the_client_owned_folder() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp("install");
        // 单文件：原样放进去并可以运行。
        let raw = root.join("claude.bin");
        fs::write(&raw, b"#!/bin/sh\n").unwrap();
        let program = cli::install_at(&root, source("claude_code", "linux"), &raw).unwrap();
        assert_eq!(program, root.join("claude_code").join("claude"));
        assert_eq!(
            fs::metadata(&program).unwrap().permissions().mode() & 0o777,
            0o755
        );
        // 已经装好的不覆盖。
        assert_eq!(
            cli::install_at(&root, source("claude_code", "linux"), &raw),
            Err("already_installed")
        );
        // Pi 的包是一个 `pi/` 目录，主程序和它的资源一起放。
        let package = root.join("pi.tgz");
        tgz(&package, |builder| {
            file(builder, "pi/pi", b"#!/bin/sh\n", 0o755);
            file(builder, "pi/theme/dark.json", b"{}", 0o644);
        });
        let program = cli::install_at(&root, source("pi", "linux"), &package).unwrap();
        assert_eq!(program, root.join("pi").join("pi"));
        assert!(root.join("pi/theme/dark.json").is_file());
        // 上次没装完留下的空目录：清掉重来。
        fs::create_dir(root.join("opencode")).unwrap();
        let package = root.join("opencode.tgz");
        tgz(&package, |builder| {
            file(builder, "package/package.json", b"{}", 0o644);
            file(builder, "package/bin/opencode", b"#!/bin/sh\n", 0o755);
        });
        let program = cli::install_at(&root, source("opencode", "linux"), &package).unwrap();
        assert_eq!(program, root.join("opencode").join("opencode"));
        assert!(!root.join("opencode/package.json").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_package_that_reaches_outside_or_lacks_the_program_installs_nothing() {
        let root = temp("reject");
        let leftovers = |root: &Path| {
            fs::read_dir(root)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .count()
        };
        let package = root.join("bad.tgz");
        // 没有主程序。
        tgz(&package, |builder| {
            file(builder, "pi/readme.md", b"x", 0o644)
        });
        assert_eq!(
            cli::install_at(&root, source("pi", "linux"), &package),
            Err("invalid_download")
        );
        // 符号链接。
        tgz(&package, |builder| {
            file(builder, "pi/pi", b"x", 0o755);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_link(&mut header, "pi/link", "/etc/passwd")
                .unwrap();
        });
        assert_eq!(
            cli::install_at(&root, source("pi", "linux"), &package),
            Err("invalid_download")
        );
        // 路径往外跑。tar 库不让这样写，所以直接改包头里的名字。
        tgz(&package, |builder| {
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            header.set_mode(0o755);
            header.as_old_mut().name[..9].copy_from_slice(b"../escape");
            header.set_cksum();
            builder.append(&header, &b"x"[..]).unwrap();
        });
        assert_eq!(
            cli::install_at(&root, source("pi", "linux"), &package),
            Err("invalid_download")
        );
        assert!(!root.parent().unwrap().join("escape").exists());
        assert_eq!(leftovers(&root), 0);
        fs::remove_dir_all(root).unwrap();
    }

    /// 真的连官方源装一遍并运行。要联网，平时不跑：
    /// `cargo test -- --ignored real_official_cli`
    #[tokio::test]
    #[ignore]
    async fn real_official_cli_packages_install_and_run() {
        use super::super::download;
        let (_state, worker, _coordinator) = super::fixture();
        let client = download::build_client(None).unwrap();
        let os = catalog::platform();
        let root = temp("real");
        for tool in ["pi", "opencode", "claude_code"] {
            let source = catalog::cli_source(tool, os, catalog::architecture()).unwrap();
            let found = cli::resolve(&client, source, os).await.unwrap();
            eprintln!(
                "{tool}: {} sha256={} sha512={}",
                found.target.url, found.target.sha256, found.sha512
            );
            let folder = root.join(format!("cache-{tool}"));
            let (file, hash) = download::fetch_resolved(
                &worker,
                source,
                &folder,
                &client,
                cli::allowed_url,
                &found.target,
            )
            .await
            .unwrap();
            assert!(found.matches(&file, &hash).unwrap());
            let program = cli::install_at(&root, source, &file).unwrap();
            let output = std::process::Command::new(&program)
                .arg("--version")
                .output()
                .unwrap();
            eprintln!(
                "{tool}: {} -> {}",
                program.display(),
                String::from_utf8_lossy(&output.stdout).trim()
            );
            assert!(output.status.success());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
