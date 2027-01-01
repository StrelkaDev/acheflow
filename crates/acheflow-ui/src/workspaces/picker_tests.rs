use super::*;
use acheflow_media_api::access::{Device, Permission, Session, User};
use axum::{Json, Router, routing::get};
use std::sync::{Arc, RwLock};

fn session() -> Session {
    Session {
        project_id: Default::default(),
        server_id: "server".into(),
        user: User {
            id: "user".into(),
            name: "User".into(),
        },
        device: Device {
            id: "device".into(),
            name: "Device".into(),
            user_id: "user".into(),
            permissions: Permission::ALL.into(),
            expires_at_ms: u64::MAX,
        },
    }
}

fn saved() -> WorkspaceState {
    let mut project = Workspace {
        id: "project".into(),
        project_id: "b".repeat(64).try_into().unwrap(),
        name: "Studio".into(),
        edit_revision: 4,
        ..Default::default()
    };
    project.add_source();
    project.add_scene(crate::project::Orientation::Horizontal);
    WorkspaceState {
        infrastructure_only: false,
        server_id: "server".into(),
        revision: 4,
        summary: Some(WorkspaceSummary {
            id: project.id.clone(),
            project_id: project.project_id.clone(),
            name: project.name.clone(),
        }),
        workspace: Some(project),
        view: None,
    }
}

async fn serve(state: Arc<RwLock<WorkspaceState>>) -> (String, tokio::task::JoinHandle<()>) {
    serve_with_directory(state, vec![]).await
}

async fn serve_with_directory(
    state: Arc<RwLock<WorkspaceState>>,
    entries: Vec<ModerationWorkspace>,
) -> (String, tokio::task::JoinHandle<()>) {
    let identity = Session {
        project_id: state
            .read()
            .unwrap()
            .summary
            .as_ref()
            .map(|s| s.project_id.clone())
            .unwrap_or_default(),
        server_id: state.read().unwrap().server_id.clone(),
        ..session()
    };
    let actor = identity.clone();
    let app = Router::new()
        .route("/api/access/contributions",get(move ||async move{
            Json(serde_json::json!({"member":true,"server_id":actor.server_id,"device_id":actor.device.id,"user_id":actor.user.id,"project_id":actor.project_id,"effective_permissions":actor.device.permissions,"contributions":[]}))
        }))
        .route(
            "/api/access/session",
            get(move || async move { Json(identity) }),
        )
        .route(
            "/api/workspace",
            get(move || async move { Json(state.read().unwrap().clone()) }),
        )
        .route(
            "/api/moderation/workspaces",
            get(move || async move { Json(entries) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    (
        endpoint,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}

#[tokio::test]
async fn stale_network_choice_cannot_open_another_project_or_server() {
    let state = Arc::new(RwLock::new(saved()));
    let (endpoint, server) = serve(state.clone()).await;
    let mut entries = discover(endpoint, "server".into(), false, vec![]).await;
    let item = entries.projects.pop().unwrap();
    assert!(item.load().await.is_ok());
    {
        let mut current = state.write().unwrap();
        let other = acheflow_media_api::server_workspace::ProjectId::new();
        current.workspace.as_mut().unwrap().project_id = other.clone();
        current.summary.as_mut().unwrap().project_id = other;
    }
    assert!(matches!(item.load().await, Err(message) if message==CHANGED));
    *state.write().unwrap() = WorkspaceState {
        server_id: "other".into(),
        ..saved()
    };
    assert!(matches!(item.load().await, Err(message) if message==CHANGED));
    server.abort();
}

use blitz_dom::{Document, DocumentConfig};
use blitz_traits::{events::*, shell::Viewport};
use dioxus_native::DioxusDocument;
use std::cell::Cell;

struct Fixture {
    endpoint: String,
    project: Cell<Option<Signal<Workspace>>>,
    catalog: Cell<Option<Signal<Catalog>>>,
}

fn app() -> Element {
    let fixture = use_context::<Rc<Fixture>>();
    let catalog = use_signal(|| {
        let mut catalog = Catalog::default();
        catalog.set_language(crate::localization::LanguagePreference::Ru);
        let mut first = saved().workspace.unwrap();
        first.server_url = fixture.endpoint.clone();
        catalog.update(first);
        catalog.add(Workspace {
            name: "Empty".into(),
            server_url: fixture.endpoint.clone(),
            ..Default::default()
        });
        catalog.active = 1;
        catalog
    });
    let project = use_signal(|| catalog.peek().current().clone());
    let status = use_signal(|| StorageStatus::Saved);
    use_context_provider(|| catalog);
    use_context_provider(|| Rc::new(ClientCatalog::default()));
    let language = crate::localization::provide(catalog);
    super::super::persistence::use_persistence(false, project, catalog, status);
    server_access::provide_session(project, |_| async { None });
    crate::server_settings::provide(project, catalog, true);
    fixture.project.set(Some(project));
    fixture.catalog.set(Some(catalog));
    rsx! {
        style {{include_str!("../dashboard.css")}}
        crate::dashboard::DashboardShell {project,catalog,storage_status:status,language:language.tag()}
    }
}

fn settle(doc: &mut DioxusDocument) {
    for _ in 0..50 {
        if !doc.poll(None) {
            doc.inner.borrow_mut().resolve(0.);
            return;
        }
    }
    panic!("picker did not settle");
}

fn click(doc: &mut DioxusDocument, selector: &str) {
    let point = {
        let document = doc.inner.borrow();
        let id = document.query_selector(selector).unwrap().unwrap();
        document.get_node(id).unwrap().absolute_position(8., 8.)
    };
    let pointer = |pressed| BlitzPointerEvent {
        id: BlitzPointerId::Mouse,
        is_primary: true,
        coords: PointerCoords {
            page_x: point.x,
            page_y: point.y,
            screen_x: point.x,
            screen_y: point.y,
            client_x: point.x,
            client_y: point.y,
        },
        button: MouseEventButton::Main,
        buttons: if pressed {
            MouseEventButtons::Primary
        } else {
            MouseEventButtons::None
        },
        mods: Modifiers::empty(),
        details: Default::default(),
        element: Default::default(),
        active_pointers: Default::default(),
    };
    doc.handle_ui_event(UiEvent::PointerMove(pointer(false)));
    doc.handle_ui_event(UiEvent::PointerDown(pointer(true)));
    doc.handle_ui_event(UiEvent::PointerUp(pointer(false)));
    settle(doc);
}

async fn wait_for(doc: &mut DioxusDocument, condition: impl Fn(&DioxusDocument) -> bool) {
    for _ in 0..150 {
        settle(doc);
        if condition(doc) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("picker timed out");
}

#[tokio::test]
async fn local_workspace_round_trip_in_studio() {
    let (endpoint, server) = serve(Arc::new(RwLock::new(saved()))).await;
    let fixture = Rc::new(Fixture {
        endpoint,
        project: Cell::new(None),
        catalog: Cell::new(None),
    });
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(fixture.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    doc.inner
        .borrow_mut()
        .set_viewport(Viewport::new(2560, 1800, 2., Default::default()));
    let catalog = fixture.catalog.get().unwrap();
    wait_for(&mut doc, |_| catalog.peek().workspaces[0].replica.is_some()).await;
    let project = fixture.project.get().unwrap();
    for _ in 0..3 {
        click(&mut doc, ".workspace-switch");
        click(&mut doc, ".workspace-list button:last-child");
        assert_eq!(catalog.peek().active_id(), 2);
        click(&mut doc, ".workspace-switch");
        click(&mut doc, ".workspace-list button:first-child");
        assert_eq!(catalog.peek().active_id(), 1);
        assert_eq!(project.peek().sources.len(), 1);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        settle(&mut doc);
    }
    server.abort();
}

#[tokio::test]
async fn connected_workspace_round_trip_preserves_the_local_draft() {
    let (endpoint, server) = serve(Arc::new(RwLock::new(saved()))).await;
    let fixture = Rc::new(Fixture {
        endpoint,
        project: Cell::new(None),
        catalog: Cell::new(None),
    });
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(fixture.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    doc.inner
        .borrow_mut()
        .set_viewport(Viewport::new(2560, 1800, 2., Default::default()));
    let mut project = fixture.project.get().unwrap();
    let catalog = fixture.catalog.get().unwrap();
    wait_for(&mut doc, |_| catalog.peek().workspaces[0].replica.is_some()).await;
    click(&mut doc, "[data-section=Network]");
    project.write().name = "Draft title".into();
    settle(&mut doc);
    for _ in 0..2 {
        click(&mut doc, ".workspace-switch");
        click(&mut doc, ".workspace-list button:last-child");
        assert_eq!(project.peek().name, "Empty");
        assert_eq!(catalog.peek().active_id(), 2);
        click(&mut doc, ".workspace-switch");
        click(&mut doc, ".workspace-list button:first-child");
        assert_eq!(project.peek().name, "Draft title");
        assert_eq!(project.peek().sources.len(), 1);
    }
    click(&mut doc, ".workspace-switch");
    wait_for(&mut doc, |d| {
        d.inner
            .borrow()
            .query_selector(".network-choice")
            .unwrap()
            .is_some()
    })
    .await;
    click(&mut doc, ".network-choice");
    wait_for(&mut doc, |d| {
        d.inner
            .borrow()
            .query_selector(".project-picker")
            .unwrap()
            .is_none()
    })
    .await;
    click(&mut doc, ".workspace-switch");
    wait_for(&mut doc, |d| {
        d.inner
            .borrow()
            .query_selector(".network-choice.selected")
            .unwrap()
            .is_some()
    })
    .await;
    assert_eq!(project.peek().name, "Draft title");
    assert_eq!(catalog.peek().workspaces.len(), 2);
    {
        let dom = doc.inner.borrow();
        let node = |selector| {
            dom.get_node(dom.query_selector(selector).unwrap().unwrap())
                .unwrap()
        };
        let manager = node(".workspace-manager");
        let project_row = node(".network-choice.selected");
        let manager_width = manager.final_layout().size.width;
        assert!(project_row.final_layout().size.width > 0.);
        assert!(project_row.final_layout().size.width <= manager_width);
        assert!(
            dom.query_selector(".server-workspace-card")
                .unwrap()
                .is_none()
        );
    }
    click(&mut doc, ".remove-local");
    assert_eq!(catalog.peek().workspaces.len(), 2);
    click(
        &mut doc,
        ".local-projects .project-tabs:last-child button:last-child",
    );
    assert_eq!(catalog.peek().workspaces.len(), 2);
    click(&mut doc, ".workspace-actions button:last-child");
    assert!(
        doc.inner
            .borrow()
            .query_selector(".server-workspace-card")
            .unwrap()
            .is_some()
    );
    server.abort();
}

#[tokio::test]
async fn infrastructure_directory_lists_paired_studios_without_owning_a_project() {
    let state = Arc::new(RwLock::new(saved()));
    let (studio, host) = serve(state.clone()).await;
    let entry = ModerationWorkspace {
        server_id: "server".into(),
        workspace_id: "project".into(),
        name: "Studio".into(),
        endpoint: String::new(),
    };
    let directory = WorkspaceState {
        infrastructure_only: true,
        server_id: "directory".into(),
        revision: 0,
        summary: None,
        workspace: None,
        view: None,
    };
    let (url, anchor) =
        serve_with_directory(Arc::new(RwLock::new(directory)), vec![entry.clone()]).await;
    let known = vec![(studio.clone(), "server".into())];
    let entries = discover(url.clone(), "directory".into(), false, known.clone()).await;
    assert_eq!(entries.moderation, vec![entry]);
    assert_eq!(entries.projects.len(), 1);
    assert_eq!(entries.projects[0].endpoint, studio);
    {
        let mut current = state.write().unwrap();
        current.workspace.as_mut().unwrap().id = "replacement".into();
        current.summary.as_mut().unwrap().id = "replacement".into();
    }
    assert!(
        discover(url, "directory".into(), false, known)
            .await
            .projects
            .is_empty()
    );
    anchor.abort();
    host.abort();
}

#[tokio::test]
async fn offline_projects_create_switch_and_remove_without_a_session() {
    let fixture = Rc::new(Fixture {
        endpoint: "http://127.0.0.1:1".into(),
        project: Cell::new(None),
        catalog: Cell::new(None),
    });
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app).with_root_context(fixture.clone()),
        DocumentConfig::default(),
    );
    doc.initial_build();
    doc.inner
        .borrow_mut()
        .set_viewport(Viewport::new(2560, 1800, 2., Default::default()));
    settle(&mut doc);
    let catalog = fixture.catalog.get().unwrap();
    let project = fixture.project.get().unwrap();
    let old = project.peek().target();
    click(&mut doc, ".workspace-switch");
    click(&mut doc, ".new-project");
    click(&mut doc, ".local-projects input");
    let mut key = BlitzKeyEvent {
        key: Key::Character("B".into()),
        code: Code::KeyB,
        modifiers: Modifiers::empty(),
        location: Location::Standard,
        is_auto_repeating: false,
        is_composing: false,
        state: KeyState::Pressed,
        text: Some("B".into()),
    };
    doc.handle_ui_event(UiEvent::KeyDown(key.clone()));
    key.state = KeyState::Released;
    doc.handle_ui_event(UiEvent::KeyUp(key));
    settle(&mut doc);
    click(&mut doc, ".local-projects .primary");
    assert_eq!(catalog.peek().workspaces.len(), 3);
    assert_eq!(catalog.peek().active_record().project_name, "B");
    assert_eq!(old.workspace_id, project.peek().id);
    assert_ne!(old.project_id, project.peek().project_id);
    assert!(catalog.peek().local_selection);
    click(&mut doc, ".local-projects .project-tabs button:first-child");
    assert!(old.matches(&project.peek()));
    click(&mut doc, ".workspace-switch");
    click(&mut doc, ".remove-local");
    assert_eq!(catalog.peek().workspaces.len(), 3);
    click(&mut doc, ".local-projects .access-revoke");
    assert_eq!(catalog.peek().workspaces.len(), 1);
    assert_eq!(project.peek().name, "Empty");
}
