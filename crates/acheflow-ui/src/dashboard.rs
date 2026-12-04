use crate::localization::{tr, tr_text};
use crate::{
    live::Live,
    live_client::use_live_client,
    sparks::SparksWidget,
    workspaces::{WorkspaceSwitcher, Workspaces, use_workspaces},
};
use base64::Engine;
use dioxus_native::{CustomWidgetAttr, prelude::*};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub fn dashboard() -> Element {
    let logo = use_hook(|| {
        format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD
                .encode(include_bytes!("../assets/achedev-logo.svg"))
        )
    });
    let backend = use_signal(|| "Starting GPU...".to_owned());
    let mut page = use_signal(|| "Overview");
    let monitor_tab = use_signal(|| true);
    let telemetry_interval = use_memo(move || match page() {
        "Overview" => Some(250),
        "Live" if monitor_tab() => Some(100),
        _ => None,
    });
    use_context_provider(|| crate::live_client::LiveTelemetryInterval(telemetry_interval));
    let (project, mut catalog, storage_status) = use_workspaces();
    use_context_provider(|| catalog);
    let language = crate::localization::provide(catalog);
    crate::server_settings::provide(project, catalog);
    crate::server_access::provide(project);
    let effects = use_signal(|| catalog.peek().background_animation());
    use_effect(move || {
        let enabled = effects();
        if catalog.peek().background_animation() != enabled {
            catalog.write().set_background_animation(enabled);
        }
    });
    let workspace_open = use_signal(|| false);
    let live = use_live_client(project);
    let media_mode = if live.running() { "Running" } else { "Idle" };
    crate::audio_monitor::provide(project, catalog);
    let control = crate::control_client::use_control_client(project);
    let sync = crate::workspace_sync::provide(project, catalog, control);
    crate::diagnostics::observe(live, control);
    crate::interaction::use_chat_draft(project);
    #[cfg(not(target_arch = "wasm32"))]
    let activation_notice = crate::native_activation::provide(project, page);
    let notices = || {
        rsx! {
            div {class:"workspace-notices",
                {native_activation_notice(
                    #[cfg(not(target_arch = "wasm32"))]
                    activation_notice,
                )}
                crate::workspace_sync::Notice {}
            }
        }
    };
    rsx! {
        {text_input_mount()}
        style {{include_str!("dashboard.css")}}
        div {class:"app",lang:language.tag(),
            aside {class:"sidebar",
                div {class:"brand",img {class:"brand-mark",alt:"Acheflow",src:logo}"acheflow"}
                div {class:"workspace-label",{tr("WORKSPACE")}}
                div {class:"sidebar-workspaces",WorkspaceSwitcher {project,open:workspace_open}}
                SidebarNavigation {current_page:page(), onnavigate:move|next|page.set(next)}
                SidebarFooter {backend,following:(sync.following)(),ready:(sync.ready)(),conflict:(control.sync_conflict)()}
            }
            div {class:"workspace",
                if effects(){SparksBackground {backend}}
                Workspaces {project,catalog,storage_status,open:workspace_open}
                if page()!="Live" {{notices()}}
                div {class:if live.running(){"workspace-body with-live-chat"}else{"workspace-body"},
                div {class:"tab-viewport",for tab in ["Overview","Live","Extensions","Settings"] {
                    div {key:"{tab}",class:if page()==tab{"tab-scroll active"}else{"tab-scroll"},"aria-hidden":if page()==tab{"false"}else{"true"},
                        if tab=="Live" {
                            Live {key:"{catalog.read().active_id()}",project,visible:page()=="Live",monitor_tab,workspace_notices:if page()=="Live" {notices()} else {VNode::empty()}}
                        } else {
                            main {class:"content",
                                if tab=="Overview"{
                                    div {class:"page-heading",div {h1 {{tr("Overview")}}p {{tr("Your broadcast workspace, in one place.")}}}span {class:"badge",{tr(media_mode)}}}
                                    div {class:"stats",
                                        Stat {title:tr("EXPECTED INPUTS"),value:project.read().sources.len().to_string(),detail:tr("RTMP sources")}
                                        Stat {title:tr("SCENES"),value:project.read().scenes.len().to_string(),detail:tr("Horizontal + vertical")}
                                        Stat {title:tr("RESTREAM OUTPUTS"),value:(project.read().horizontal.outputs.len()+project.read().vertical.outputs.len()).to_string(),detail:tr("Configured destinations")}
                                        Stat {title:tr("SESSION"),value:tr(media_mode),detail:tr("Media worker state"),status:true}
                                    }
                                    if page()=="Overview" {crate::live::ServerLoadPanel {}}
                                    section {class:"panel",div {class:"panel-heading",h2 {{tr("Prepare your broadcast")}}}div {class:"padded",h3 {{tr("Sources → Scenes → Studio")}}p {{tr("Register expected RTMP inputs in Live / Sources. Build compositions in Live / Scenes, set separate output profiles in Settings and monitor both formats in Studio.")}}p {{tr("FFmpeg ingests authorized RTMP sources and renders scenes. Manage the live session in Studio.")}}}}
                                }

                                if tab=="Extensions"{
                                    crate::interaction::ExtensionsPage {}
                                }
                                if tab=="Settings"{GeneralSettings {effects,project,catalog,storage_status,visible:page()=="Settings"}}
                                footer {class:"content-footer",span {{tr("ACHEFLOW / STREAM CONTROL")}}}
                            }
                        }
                    }
                }}
                if live.running(){aside {class:"live-chat-sidebar","aria-label":tr("Broadcast chat"),crate::interaction::ChatPanel {}}}
                }
            }
        }
    }
}

#[component]
fn SidebarNavigation(
    current_page: &'static str,
    onnavigate: EventHandler<&'static str>,
) -> Element {
    rsx! {
        nav {"aria-label":tr("Workspace"),
            for item in ["Overview","Live","Extensions","Settings"] {
                button {class:if current_page==item{"nav-item selected"}else{"nav-item"},"data-section":item,
                    "aria-current":if current_page==item {Some("page")} else {None},onclick:move |_|onnavigate.call(item),
                    span {class:"nav-symbol","aria-hidden":"true",if item=="Live"{"▷"}else if item=="Settings"{"⚙"}else{"▦"}}
                    span {class:"nav-label",{tr(item)}}
                }
            }
        }
    }
}

#[component]
fn SidebarFooter(
    backend: Signal<String>,
    following: bool,
    ready: bool,
    #[props(default)] conflict: bool,
) -> Element {
    let status = match (following, ready, conflict) {
        (true, _, true) => "Workspace conflict",
        (true, true, false) => "Server workspace",
        (true, false, false) => "Connecting to workspace",
        (false, _, _) => "Local draft",
    };
    rsx! {
        div {class:"sidebar-footer",
            div {class:"local-badge",span {class:"status-dot"},span {{tr(status)}}}
            p {class:"sidebar-backend",{tr_text(backend())}}
            p {class:"app-version","v{APP_VERSION}"}
        }
    }
}

fn native_activation_notice(#[cfg(not(target_arch = "wasm32"))] value: Signal<String>) -> Element {
    #[cfg(not(target_arch = "wasm32"))]
    {
        rsx! {crate::native_activation::Notice{value}}
    }
    #[cfg(target_arch = "wasm32")]
    {
        VNode::empty()
    }
}
#[component]
pub(crate) fn GeneralSettings(
    mut effects: Signal<bool>,
    project: Signal<crate::project::Workspace>,
    catalog: Signal<crate::workspaces::Catalog>,
    storage_status: Signal<crate::workspaces::StorageStatus>,
    #[props(default = true)] visible: bool,
) -> Element {
    let mut section = use_signal(|| "General");
    rsx! {
        div {class:"page-heading",div {h1 {{tr("Settings")}}p {{tr("Server connection, desktop behavior and appearance.")}}}}
        nav {class:"settings-tabs","aria-label":tr("Settings sections"),
            crate::diagnostics::TabButton {id:"settings-general",selected:section()=="General",label:tr("General"),onclick:move |_|section.set("General")}
            crate::diagnostics::TabButton {id:"settings-access",selected:section()=="Access",label:tr("Device access"),onclick:move |_|section.set("Access")}
            crate::diagnostics::TabButton {id:"settings-logs",selected:section()=="Logs",label:tr("Logs"),onclick:move |_|section.set("Logs")}
        }
        div {style:if section()=="General"{""}else{"display:none"},
        crate::localization::LanguageSettings {catalog}
        crate::server_settings::ServerSettings {project,catalog,storage_status}
        if visible && section()=="General" {crate::audio_monitor::OutputSettings {}}
        section {class:"panel",
            div {class:"panel-heading",h2 {{tr("Appearance")}}}
            div {class:"padded settings-row",
                div {h3 {{tr("Background animation")}}p {{tr("Decorative sparks in the control panel.")}}}
                button {class:"effect-button","aria-pressed":effects().to_string(),onclick:move |_|effects.set(!effects()),if effects(){{tr("Sparks: on")}}else{{tr("Sparks: off")}}}
            }
        }
        }
        if section()=="Access" {crate::server_access::Panel {project}}
        if section()=="Logs" {crate::diagnostics::LogsPanel {project}}
    }
}
#[component]
fn Stat(
    title: &'static str,
    value: String,
    detail: &'static str,
    #[props(default)] status: bool,
) -> Element {
    rsx! {div {class:if status {"stat stat-status"}else{"stat"},span {class:"stat-label","{title}"}strong {"{value}"}span {class:"stat-detail","{detail}"}}}
}
#[component]
fn SparksBackground(backend: Signal<String>) -> Element {
    let sparks = use_hook(move || CustomWidgetAttr::new(SparksWidget::new(backend)));
    rsx! {object {class:"sparks","data":sparks}}
}

fn text_input_mount() -> Element {
    #[cfg(target_arch = "wasm32")]
    {
        rsx! {crate::mobile_input::Mount {}}
    }
    #[cfg(target_os = "macos")]
    {
        rsx! {crate::native_text_input::Mount {}}
    }
    #[cfg(not(any(target_os = "macos", target_arch = "wasm32")))]
    {
        rsx! {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::{Document, DocumentConfig};
    use blitz_traits::shell::Viewport;
    use std::{cell::Cell, rc::Rc};

    #[tokio::test]
    async fn localized_dashboard_controls_fit_compact_viewports() {
        fn app() -> Element {
            let catalog = use_signal(|| {
                let mut catalog = crate::workspaces::Catalog::default();
                catalog.set_language(crate::localization::LanguagePreference::Ru);
                catalog
            });
            crate::localization::provide(catalog);
            rsx! {
                style {{include_str!("dashboard.css")}}
                div {class:"app",lang:"ru",
                    aside {class:"sidebar",
                        SidebarNavigation {
                            current_page:"Overview",onnavigate:move |_|{}
                        }
                    }
                    div {class:"workspace", main {class:"content",
                        div {class:"stats",
                            Stat {title:tr("EXPECTED INPUTS"),value:"1",detail:tr("RTMP sources")}
                            Stat {title:tr("SESSION"),value:tr("Running"),detail:tr("Media worker state"),status:true}
                        }
                        section {class:"panel",
                            div {class:"panel-heading",
                                h2 {{tr("Shared studio integrations")}}
                                button {{tr("Save this workspace to server")}}
                            }
                        }
                    }}
                }
            }
        }

        let mut document = dioxus_native::DioxusDocument::new(
            VirtualDom::new(app),
            DocumentConfig {
                font_ctx: Some(crate::font_context()),
                ..Default::default()
            },
        );
        document.initial_build();

        for width in [320, 375, 768, 1024, 1440] {
            let mut dom = document.inner.borrow_mut();
            dom.set_viewport(Viewport::new(width * 2, 1600, 2.0, Default::default()));
            dom.resolve(0.);
            let rect = |selector| {
                let node = dom
                    .get_node(dom.query_selector(selector).unwrap().unwrap())
                    .unwrap();
                (node.absolute_position(0., 0.), node.final_layout().size)
            };
            let (sidebar, sidebar_size) = rect(".sidebar");
            let (workspace, _) = rect(".workspace");
            let (nav, nav_size) = rect("[data-section='Extensions']");
            let (stats, stats_size) = rect(".stats");
            let (status, status_size) = rect(".stat-status");
            let (heading, heading_size) = rect(".panel-heading");
            let (action, action_size) = rect(".panel-heading button");
            if width <= 800 {
                assert!((sidebar_size.width - width as f32).abs() < 1., "{width}");
                assert!(
                    workspace.y >= sidebar.y + sidebar_size.height - 1.,
                    "{width}"
                );
            } else {
                assert!(
                    workspace.x >= sidebar.x + sidebar_size.width - 1.,
                    "{width}"
                );
            }
            assert!(
                nav.x + nav_size.width <= sidebar.x + sidebar_size.width,
                "{width}"
            );
            assert!(
                status.x + status_size.width <= stats.x + stats_size.width,
                "{width}"
            );
            assert!(
                action.x + action_size.width <= heading.x + heading_size.width,
                "{width}"
            );
        }
    }

    #[tokio::test]
    async fn sidebar_footer_keeps_its_rows_when_the_server_connects() {
        type Ready = Rc<Cell<Option<Signal<bool>>>>;
        fn app() -> Element {
            let ready = use_signal(|| false);
            use_context::<Ready>().set(Some(ready));
            let backend = use_signal(|| "Metal / Blitz + wgpu".into());
            rsx! {
                style {{include_str!("dashboard.css")}}
                div {class:"app",aside {class:"sidebar",SidebarFooter {backend,following:true,ready:ready()}}}
            }
        }
        let ready = Ready::default();
        let mut doc = dioxus_native::DioxusDocument::new(
            VirtualDom::new(app).with_root_context(ready.clone()),
            DocumentConfig {
                font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                    "../assets/DejaVuSans.woff2"
                ))),
                ..Default::default()
            },
        );
        doc.initial_build();
        doc.inner.borrow_mut().set_viewport(Viewport {
            window_size: (1280, 900),
            ..Default::default()
        });
        let rows = |doc: &dioxus_native::DioxusDocument| {
            let dom = doc.inner.borrow();
            [".local-badge", ".sidebar-backend", ".app-version"].map(|selector| {
                let id = dom.query_selector(selector).unwrap().unwrap();
                let node = dom.get_node(id).unwrap();
                (
                    node.absolute_position(0., 0.).y,
                    node.final_layout().size.height,
                )
            })
        };
        doc.inner.borrow_mut().resolve(0.);
        let connecting = rows(&doc);
        ready.get().unwrap().set(true);
        doc.poll(None);
        doc.inner.borrow_mut().resolve(0.);
        {
            let dom = doc.inner.borrow();
            let id = dom.query_selector(".local-badge").unwrap().unwrap();
            assert_eq!(dom.get_node(id).unwrap().text_content(), "Server workspace");
        }
        assert_eq!(rows(&doc), connecting);
        for pair in connecting.windows(2) {
            assert!(
                pair[0].1 > 0. && pair[0].0 + pair[0].1 < pair[1].0,
                "footer rows should have a positive height and gap: {connecting:?}"
            );
        }
    }
}
