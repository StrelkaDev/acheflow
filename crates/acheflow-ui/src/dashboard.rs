use crate::localization::{tr, tr_text, trf};
use crate::{
    live::Live,
    live_client::use_live_client,
    relay::{Relay, RelayTab},
    sparks::SparksWidget,
    workspaces::{WorkspaceSwitcher, Workspaces, use_workspaces},
};
use acheflow_media_api::access::Permission as P;
mod views;
use base64::Engine;
use dioxus_native::{CustomWidgetAttr, prelude::*};
use views::{View, selected};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const PROJECT_REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

pub fn dashboard() -> Element {
    let (project, catalog, storage_status) = use_workspaces();
    use_context_provider(|| catalog);
    let language = crate::localization::provide(catalog);
    let catalog_loaded = !matches!(
        &*storage_status.peek(),
        crate::workspaces::StorageStatus::Unavailable(_)
    );
    crate::server_settings::provide(project, catalog, catalog_loaded);
    crate::server_access::provide(project);
    use_context_provider(|| {
        crate::server_access::HostedInterface(!crate::media::can_choose_server())
    });
    rsx! {
        {text_input_mount()}
        style {{include_str!("dashboard.css")}}
        DashboardGate { project, catalog, language:language.tag(),
            DashboardShell { project, catalog, storage_status, language:language.tag() }
        }
    }
}

#[component]
fn DashboardGate(
    project: Signal<crate::project::Workspace>,
    catalog: Signal<crate::workspaces::Catalog>,
    language: &'static str,
    children: Element,
) -> Element {
    let access = use_context::<crate::server_access::AccessState>();
    if crate::server_access::hosted_interface() && access.session.read().is_none() {
        return rsx! {
            main {class:"device-pairing", lang:language,
                crate::server_access::Panel {project, compact:true}
                crate::localization::LanguageSettings {catalog}
            }
        };
    }
    children
}

const PAGES: [&str; 7] = [
    "Overview",
    "Live",
    "Relay",
    "Moderation",
    "Extensions",
    "Network",
    "Settings",
];

fn page_allowed(page: &str) -> bool {
    use crate::server_access::section_allowed;
    match page {
        "Overview" => section_allowed(&[P::StudioView]),
        "Extensions" => section_allowed(&[
            P::ChatSend,
            P::ChatDelete,
            P::UserTimeout,
            P::ExtensionsConfigure,
            P::ExtensionsRun,
            P::ExtensionsUpload,
            P::ExtensionsInstall,
        ]),
        "Network" | "Settings" => true,
        _ => false,
    }
}

#[component]
pub(crate) fn DashboardShell(
    project: Signal<crate::project::Workspace>,
    mut catalog: Signal<crate::workspaces::Catalog>,
    storage_status: Signal<crate::workspaces::StorageStatus>,
    language: &'static str,
) -> Element {
    let logo = use_hook(|| {
        format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD
                .encode(include_bytes!("../assets/achedev-logo.svg"))
        )
    });
    let backend = use_signal(|| "Starting GPU...".to_owned());
    let mut page = use_signal(|| "View");
    let mut network_section = use_signal(|| "Overview");
    let monitor_tab = use_signal(|| true);
    let indicator_telemetry = use_signal(|| false);
    use_context_provider(|| crate::scene_preview::IndicatorTelemetry(indicator_telemetry));
    let relay_tab = use_signal(|| RelayTab::Settings);
    let telemetry_interval = use_memo(move || match page() {
        "Overview" => Some(250),
        "Network" if network_section() == "Servers" => Some(500),
        "Relay" if relay_tab() == RelayTab::Settings => Some(250),
        "Live" if monitor_tab() || indicator_telemetry() => Some(100),
        _ => None,
    });
    use_context_provider(|| crate::live_client::LiveTelemetryInterval(telemetry_interval));
    let effects = use_signal(|| catalog.peek().background_animation());
    use_effect(move || {
        let enabled = effects();
        if catalog.peek().background_animation() != enabled {
            catalog.write().set_background_animation(enabled);
        }
    });
    let mut workspace_open = use_signal(|| false);
    let mut menu = use_signal(|| false);
    let mut root = use_signal(|| None::<dioxus_native::NodeHandle>);
    use_tab_visibility(root);
    let mut moderation_target =
        use_signal(|| None::<acheflow_media_api::project_events::ModerationWorkspace>);
    use_context_provider(|| moderation_target);
    let access = use_context::<crate::server_access::AccessState>();
    let monitor_owner = use_memo(move || {
        (
            catalog.read().active_id(),
            crate::media::server_url(&project.read(), "").ok(),
            access.session.read().clone(),
        )
    });
    use_effect(move || {
        monitor_owner();
        if moderation_target.peek().is_some() {
            moderation_target.set(None);
        }
    });
    let live = use_live_client(project);
    crate::media::provide_encoder_discovery(project);

    let current_project = use_memo(move || project.read().project_id.clone());
    let mut previous = use_signal(|| project.peek().project_id.clone());
    use_effect(move || {
        let id = current_project();
        if *previous.peek() != id {
            previous.set(id);
            page.set("View");
        }
    });
    let (key, options, extras) = views::registry(project, access);
    let active = selected(&options, catalog.read().preferred_view(&key));
    let route = active.as_ref().map(|v| v.page).unwrap_or("Settings");
    let requested = page();
    let current_page = if page_allowed(requested) {
        requested
    } else {
        route
    };
    use_effect(use_reactive((&route,), move |(route,)| {
        if route != "Settings"
            && matches!(page(), "View" | "Live" | "Relay" | "Moderation" | "Guest")
            && page() != route
        {
            page.set(route)
        }
    }));
    let monitor_key = key.clone();
    let chat_docked = live.chat_docked()
        && current_page != "Moderation"
        && !(current_page == "Relay" && relay_tab().visible() == RelayTab::Preview)
        && crate::server_access::section_allowed(&[P::ChatRead, P::ChatSend]);
    let manage_workspace = crate::server_access::workspace_editor_visible();
    let media_mode = match (live.live_active(), live.relay_active()) {
        (true, true) => "Live + Relay",
        (true, false) => "Live",
        (false, true) => "Relay",
        _ => "Idle",
    };
    use_effect(move || {
        if moderation_target().is_some() {
            catalog.write().remember_view(
                monitor_key.clone(),
                acheflow_media_api::server::MODERATION.into(),
            );
            page.set("Moderation");
        }
    });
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
        div {class:"app dashboard",lang:language,
            onmounted:move |event|root.set(event.data().downcast::<dioxus_native::NodeHandle>().cloned()),
            onkeydown:move |event|if event.key()==Key::Named(NamedKey::Escape) {menu.set(false);},
            aside {class:"sidebar",
                crate::server_settings::ActionButton {class:"menu-toggle",aria_label:tr("Workspace"),expanded:menu(),
                    onclick:move |_|{workspace_open.set(false);menu.toggle();},if menu() {"×"} else {"☰"}}
                span {class:"section-name",if current_page=="Guest" {{active.as_ref().map(|v|v.label.clone()).unwrap_or_default()}}else{{tr(current_page)}}}
                div {class:"brand",img {class:"brand-mark",alt:"Acheflow",src:logo}"acheflow"}
                div {class:"workspace-label",{tr("WORKSPACE")}}
                div {class:"sidebar-workspaces",onclick:move |_|menu.set(false),WorkspaceSwitcher {project,catalog,open:workspace_open}}
                div {class:if menu() {"global-links expanded"}else{"global-links"},
                SidebarNavigation {options:options.clone(),active:active.clone(),current_page,
                    onchange:move|next:View|{
                        if next.page!="Moderation" {moderation_target.set(None);}
                        catalog.write().remember_view(key.clone(),next.id);
                        menu.set(false);page.set(next.page);
                    },
                    onnavigate:move|next|{menu.set(false);page.set(next);}}}
                SidebarFooter {backend,empty:(sync.empty)(),following:(sync.following)(),ready:(sync.ready)(),conflict:(control.sync_conflict)()}
            }
            div {class:"workspace",
                if effects(){SparksBackground {backend}}
                if manage_workspace || !crate::server_access::hosted_interface() {Workspaces {project,catalog,storage_status,open:workspace_open, onnetwork:move |section|{network_section.set(section);page.set("Network");}}}
                else {crate::workspaces::NetworkPicker {project,catalog,open:workspace_open}}
                if current_page!="Live" {{notices()}}
                if current_page!="Guest" && current_page==route {
                    for view in extras.clone(){views::GuestEntry{key:"{view.id}",view}}
                }
                div {class:if chat_docked{"workspace-body with-live-chat"}else{"workspace-body"},
                div {class:"tab-viewport",if current_page=="Guest" {
                    div {class:"tab-scroll active",main{class:"content",if let Some(view)=active.clone(){h1{"{view.label}"} views::GuestEntry{view}}
                    for view in extras.clone(){views::GuestEntry{key:"{view.id}",view}}}}
                }
                for tab in PAGES.into_iter().filter(|tab|page_allowed(tab)||options.iter().any(|v|v.page==*tab)) {
                    div {key:"{tab}",class:if current_page==tab{"tab-scroll active"}else{"tab-scroll"},"aria-hidden":if current_page==tab{"false"}else{"true"},
                        if tab=="Live" {
                            Live {key:"{catalog.read().active_id()}",project,visible:current_page=="Live",monitor_tab,workspace_notices:if current_page=="Live" {notices()} else {VNode::empty()}}
                        } else if tab=="Relay" {
                            Relay {project,visible:current_page=="Relay",tab:relay_tab}
                        } else if tab=="Moderation" {
                            if current_page=="Moderation" {crate::moderation::Moderation {project}}
                        } else {
                            main {class:if matches!(tab,"Settings"|"Network"|"Extensions") {"content section-content"}else{"content"},
                                if tab=="Overview"{
                                    div {class:"page-heading",div {h1 {{tr("Overview")}}p {{tr("Your broadcast workspace, in one place.")}}}span {class:"badge",{tr(media_mode)}}}
                                    div {class:"stats",
                                        Stat {title:tr("EXPECTED INPUTS"),value:project.read().sources.len().to_string(),detail:tr("Configured sources")}
                                        Stat {title:tr("SCENES"),value:project.read().scenes.len().to_string(),detail:tr("Horizontal + vertical")}
                                        Stat {title:tr("RESTREAM OUTPUTS"),value:(project.read().horizontal.outputs.len()+project.read().vertical.outputs.len()).to_string(),detail:tr("Configured destinations")}
                                        Stat {title:tr("SESSION"),value:tr(media_mode),detail:tr("Media worker state"),status:true}
                                    }
                                    if current_page=="Overview" {HostSummary {project} crate::live::ServerLoadPanel {}}
                                    if manage_workspace {section {class:"panel",div {class:"panel-heading",h2 {{tr("Prepare your broadcast")}}}div {class:"padded",h3 {{tr("Sources → Scenes → Studio")}}p {{tr("Add sources in Live / Sources. Build compositions in Live / Scenes, configure output profiles in Settings and monitor both formats in Studio.")}}p {{tr("Manage the live session in Studio.")}}}}}
                                }

                                if tab=="Extensions"{
                                    crate::interaction::ExtensionsPage {}
                                }
                                if tab=="Network" && current_page=="Network" {Network {project,catalog,storage_status,section:network_section, status:workspace_status((sync.following)(),(sync.ready)(),(control.sync_conflict)(),(sync.empty)())}}
                                if tab=="Settings"{GeneralSettings {effects,project,catalog,visible:current_page=="Settings"}}
                            }
                        }
                    }
                }}
                BroadcastChat {docked:chat_docked}
                }
            }
        }
    }
}

// Blitz owns the tab layout. Reveal only after a selection or layout change
// so a reader can pan away from the selected tab without snapping back.
fn use_tab_visibility(root: Signal<Option<dioxus_native::NodeHandle>>) {
    use_future(move || async move {
        let mut previous = Vec::new();
        loop {
            crate::scene_preview::pause(120).await;
            let Some(handle) = root.peek().clone() else {
                continue;
            };
            let Some(doc) = handle.try_doc() else {
                continue;
            };
            if doc.viewport().window_size.0 as f32 / doc.viewport().scale() > 960. {
                continue;
            }
            let mut current = Vec::new();
            let mut offsets = Vec::new();
            const SELECTED: &str = ".tab-scroll.active .subnav > .selected, .tab-scroll.active .settings-tabs > .selected, .tab-scroll.active .project-tabs > .selected";
            for id in doc.query_selector_all(SELECTED).unwrap_or_default() {
                let Some(parent) = doc.get_node(id).and_then(|n| n.parent) else {
                    continue;
                };
                let Some(row) = doc.get_node(parent) else {
                    continue;
                };
                let Some(tab) = doc.get_node(id) else {
                    continue;
                };
                let layout = tab.final_layout();
                let width = row.client_width();
                if width <= 0. {
                    continue;
                }
                let left = layout.location.x;
                let right = left + layout.size.width;
                current.push((id, parent, left, right, width));
                if !previous.contains(&(id, parent, left, right, width)) {
                    let x = row.scroll_offset().x as f32;
                    let target = x.max(right - width + 4.).min(left - 4.).max(0.);
                    if (target - x).abs() > 0.5 {
                        offsets.push((parent, target));
                    }
                }
            }
            previous = current;
            drop(doc);
            for (id, x) in offsets {
                handle
                    .doc_mut()
                    .scroll_to(id, x.into(), 0., blitz_dom::ScrollBehavior::Instant);
            }
        }
    });
}

#[component]
fn SidebarNavigation(
    options: Vec<View>,
    active: Option<View>,
    current_page: &'static str,
    onchange: EventHandler<View>,
    onnavigate: EventHandler<&'static str>,
) -> Element {
    let route = active.as_ref().map(|v| v.page);
    let choices = options
        .iter()
        .map(|v| (v.id.clone(), v.label.clone()))
        .collect::<Vec<_>>();
    rsx! {
        if options.is_empty() {
            p {class:"form-help",{tr("No available view. Check the project type, running services and device permissions.")}}
        }
        if options.len() > 1 {div {class:"sidebar-mode",
            crate::extension_panel::KeyedPanelSelect {
                label:tr("Project view"),value:active.as_ref().map(|v|v.id.clone()).unwrap_or_default(),options:choices,
                onselect:move |value:String| {
                    if let Some(option)=options.iter().find(|v|v.id==value){onchange.call(option.clone());}
                },
            }
        }}
        nav {"aria-label":tr("Workspace"),
            for item in ["Overview",route.unwrap_or(""),"Extensions","Network","Settings"].into_iter().filter(|item|Some(*item)==route||page_allowed(item)) {
                button {class:if current_page==item{"nav-item selected"}else{"nav-item"},"data-section":item,
                    "aria-current":if current_page==item {Some("page")} else {None},onclick:move |_|onnavigate.call(item),
                    span {class:"nav-symbol","aria-hidden":"true",if item=="Live"{"▷"}else if item=="Relay"{"⇄"}else if item=="Network"{"⇆"}else if item=="Settings"{"⚙"}else{"▦"}}
                    span {class:"nav-label",if item=="Guest" {{active.as_ref().unwrap().label.clone()}}else{{tr(item)}}}
                }
            }
        }
    }
}

#[component]
pub(crate) fn BroadcastChat(docked: bool) -> Element {
    rsx! {
        if docked {
            aside {class:"live-chat-sidebar","aria-label":tr("Broadcast chat"),crate::interaction::ChatPanel {}}
        }
    }
}

#[component]
fn SidebarFooter(
    backend: Signal<String>,
    following: bool,
    ready: bool,
    #[props(default)] conflict: bool,
    #[props(default)] empty: bool,
) -> Element {
    let status = if following
        && try_consume_context::<crate::workspace_sync::WorkspaceSync>()
            .is_some_and(|sync| (sync.infrastructure_only)())
    {
        "Infrastructure-only server"
    } else {
        workspace_status(following, ready, conflict, empty)
    };
    rsx! {
        div {class:"sidebar-footer",
            div {class:"local-badge",span {class:"status-dot",style:if conflict{"background:#ef825b"}else if !ready || !following{"background:#91a0b4"}else{""}},span {{tr(status)}}}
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
fn workspace_status(following: bool, ready: bool, conflict: bool, empty: bool) -> &'static str {
    match (following, ready, conflict) {
        (true, _, true) => "Workspace conflict",
        (true, true, false) => "Server workspace",
        (true, false, false) if empty => "No saved workspace on server",
        (true, false, false) => "Connecting to workspace",
        (false, _, _) => "Local draft",
    }
}

#[component]
pub(crate) fn Network(
    project: Signal<crate::project::Workspace>,
    catalog: Signal<crate::workspaces::Catalog>,
    storage_status: Signal<crate::workspaces::StorageStatus>,
    mut section: Signal<&'static str>,
    status: &'static str,
) -> Element {
    let access = use_context::<crate::server_access::AccessState>();
    let session = access.session.read();
    let connected = session.is_some();
    let admin = crate::server_access::allows(P::AccessManage);
    let can_configure = crate::server_access::allows(P::MediaManage)
        || crate::media::can_choose_server()
        || crate::media::encoders_visible()
        || crate::server_access::section_allowed(&[
            P::ServerConfigure,
            P::ExtensionsConfigure,
            P::ChatSend,
            P::ChatDelete,
            P::UserTimeout,
        ]);
    let current = match section() {
        "Participants" | "Synchronization" if !admin => "Overview",
        "Servers" if !admin && !can_configure => "Overview",
        current => current,
    };
    let address = crate::media::server_url(&project.read(), "").unwrap_or_default();
    let availability = crate::server_settings::availability();
    let infrastructure_only = try_consume_context::<crate::workspace_sync::WorkspaceSync>()
        .is_some_and(|sync| (sync.infrastructure_only)());

    rsx! {
        div {class:"page-heading",div {h1 {{tr("Network")}}p {"{project.read().name}"}}}
        nav {class:"settings-tabs","aria-label":tr("Network"),
            for (id,label,visible) in [
                ("network-overview","Overview",true),
                ("network-servers","Servers",admin || can_configure),
                ("network-devices","Devices",true),
                ("network-participants","Participants",admin),
                ("network-sync","Synchronization",admin),
            ] {
                if visible {
                    crate::diagnostics::TabButton {id,selected:current==label,label:tr(label),onclick:move |_|section.set(label)}
                }
            }
        }
        if connected || current=="Devices" {
            crate::server_access::Panel {project,section:current}
        }
        // Mount the selected pane as a unit. Dioxus can otherwise try to place
        // new controls relative to a sibling removed in the same update.
        for pane in [current] {
            div {key:"{pane}",
                if current=="Overview" {
                    section {class:"access-card network-card network-summary-card",
                        div {class:"access-card-heading",h3 {{tr("Current connection")}}}
                        div {class:"network-connection",
                            article {class:"network-node",
                                h4 {{tr("This device")}}
                                if let Some(session) = session.as_ref() {p {"{session.device.name} ({session.user.name})"}}
                                span {class:"badge",role:"status",{tr(if connected {"Device connected"} else {"Device not connected"})}}
                            }
                            span {class:"network-connection-line","aria-hidden":"true"}
                            article {class:"network-node",
                                h4 {{tr("Workspace server")}}
                                if !address.is_empty() {p {"{address}"}}
                                span {class:"badge",role:"status",{tr(availability)}}
                                span {class:"badge",role:"status",{tr(if infrastructure_only {"Infrastructure-only server"} else {status})}}
                            }
                        }
                        if !connected {
                            div {class:"network-card-action",
                                crate::server_settings::ActionButton {onclick:move |_|section.set("Devices"),{tr("Open Devices")}}
                            }
                        }
                    }
                }
                if admin && let (Some(session), Ok(endpoint)) = (
                    session.as_ref(), crate::media::server_url(&project.read(), "/api/server-membership"),
                ) {
                    crate::server_access::NetworkMembership {
                        key:"{endpoint}/{session.server_id}/{session.device.id}",
                        endpoint, section:current, ondevices:move |_|section.set("Devices"),
                    }
                }
                if current=="Servers" && connected {
                    HostSummary {project}
                    if crate::server_access::allows(P::MediaManage) {crate::live::ServerLoadPanel {}}
                    for endpoint in catalog.read().other_servers(&project.read()) {
                        OtherServerLoad {key:"{project.read().id}/{address}/{endpoint}",endpoint,workspace:project.read().id.clone()}
                    }
                }
                if current=="Servers" && can_configure {
                    if !connected {
                        p {class:"form-help",{tr("Your own local server connects automatically. For a remote server, enter its HTTPS address, then open Devices to pair.")}}
                    }
                    crate::server_settings::ServerSettings {project,catalog,storage_status}
                }
            }
        }
    }
}

#[component]
pub(crate) fn GeneralSettings(
    mut effects: Signal<bool>,
    project: Signal<crate::project::Workspace>,
    catalog: Signal<crate::workspaces::Catalog>,
    #[props(default = true)] visible: bool,
) -> Element {
    let mut section = use_signal(|| "General");
    let show_logs = crate::server_access::section_allowed(&[P::ServerLogsRead]);
    let current = if section() == "Logs" && !show_logs {
        "General"
    } else {
        section()
    };
    rsx! {
        div {class:"page-heading",div {h1 {{tr("Settings")}}p {{tr("Desktop behavior and appearance.")}}}}
        nav {class:"settings-tabs","aria-label":tr("Settings sections"),
            crate::diagnostics::TabButton {id:"settings-general",selected:current=="General",label:tr("General"),onclick:move |_|section.set("General")}
            if cfg!(not(target_arch = "wasm32")) {
                crate::diagnostics::TabButton {id:"settings-local-server",selected:current=="Local server",label:tr("Local server"),onclick:move |_|section.set("Local server")}
            }
            if show_logs {crate::diagnostics::TabButton {id:"settings-logs",selected:current=="Logs",label:tr("Logs"),onclick:move |_|section.set("Logs")}}
        }
        div {class:"general-settings","aria-hidden":(current!="General").to_string(),
        crate::localization::LanguageSettings {catalog}
        if visible && current=="General" && (crate::server_access::local_draft() || crate::server_access::allows_all(&P::AUDIO_MONITORING)) {crate::audio_monitor::OutputSettings {}}
        section {class:"panel",
            div {class:"panel-heading",h2 {{tr("Appearance")}}}
            div {class:"padded settings-row",
                div {h3 {{tr("Background animation")}}p {{tr("Decorative sparks in the control panel.")}}}
                button {class:"effect-button","aria-pressed":effects().to_string(),onclick:move |_|effects.set(!effects()),if effects(){{tr("Sparks: on")}}else{{tr("Sparks: off")}}}
            }
        }
        section {class:"panel",
            div {class:"panel-heading",h2 {{tr("About Acheflow")}}}
            div {class:"padded",
                p {{trf("Version {0}", &[&APP_VERSION])}}
                p {a {class:"about-project-link",href:PROJECT_REPOSITORY,target:"_blank",rel:"noopener noreferrer",{tr("Acheflow on GitHub")}}}
            }
        }
        }
        if current=="Local server" {crate::server_settings::LocalSettings {project,catalog}}
        if current=="Logs" {crate::diagnostics::LogsPanel {project}}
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
    async fn compact_header_keeps_the_selected_tab_visible_after_rotation() {
        fn app() -> Element {
            let mut root = use_signal(|| None);
            use_tab_visibility(root);
            rsx! {
                style {{include_str!("dashboard.css")}}
                div {class:"app dashboard",lang:"ru",
                    onmounted:move |event|root.set(event.data().downcast::<dioxus_native::NodeHandle>().cloned()),
                    aside {class:"sidebar",
                        button {class:"menu-toggle","☰"}
                        span {class:"section-name","Модерация"}
                        div {class:"sidebar-workspaces",button {class:"workspace-switch",
                            span {class:"workspace-switch-name","Очень длинное название рабочего пространства"}
                        }}
                        div {class:"global-links",button {"Project view"}}
                    }
                    div {class:"workspace",div {class:"tab-scroll active",
                        nav {class:"subnav",
                            for name in ["Аналитика","Предпросмотр","Чат","Интерактив"] {button {"{name}"}}
                            button {class:"selected","История событий"}
                        }
                    }}
                }
            }
        }
        let mut document =
            dioxus_native::DioxusDocument::new(VirtualDom::new(app), DocumentConfig::default());
        document.initial_build();
        for (w, h) in [
            (360, 800),
            (800, 360),
            (390, 844),
            (844, 390),
            (412, 915),
            (915, 412),
        ] {
            {
                let mut dom = document.inner.borrow_mut();
                dom.set_viewport(Viewport::new(w, h, 1., Default::default()));
                dom.resolve(0.);
            }
            document.poll(None);
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            document.poll(None);
            let mut dom = document.inner.borrow_mut();
            dom.resolve(0.);
            let rect = |sel| {
                dom.get_client_bounding_rect(dom.query_selector(sel).unwrap().unwrap())
                    .unwrap()
            };
            let tab = rect(".selected");
            assert!(rect(".sidebar").height + rect(".subnav").height <= 104.);
            assert!(rect(".menu-toggle").width >= 44.);
            assert!(rect(".workspace-switch").x + rect(".workspace-switch").width <= w as f64);
            assert!(
                tab.height >= 44. && tab.x >= 0. && tab.x + tab.width <= w as f64,
                "{w}: {tab:?}"
            );
        }
    }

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
                            options:views::builtins(None),active:selected(&views::builtins(None),Some(acheflow_media_api::server::RELAY)),
                            current_page:"Overview",onchange:move |_|{},onnavigate:move |_|{}
                        }
                    }
                    div {class:"workspace", main {class:"content",
                        div {class:"stats",
                            Stat {title:tr("EXPECTED INPUTS"),value:"1",detail:tr("Configured sources")}
                            Stat {title:tr("SESSION"),value:tr("Relay"),detail:tr("Media worker state"),status:true}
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
            let (nav, nav_size) = rect("[data-section='Relay']");
            let (_, mode_size) = rect(".sidebar-mode button[aria-haspopup=listbox]");
            assert!(mode_size.height < 36., "mode label wraps at {width}px");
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

    #[test]
    fn empty_server_is_distinct_from_a_pending_connection_and_a_local_draft() {
        assert_eq!(
            super::workspace_status(true, false, false, true),
            "No saved workspace on server"
        );
        assert_eq!(
            super::workspace_status(true, false, false, false),
            "Connecting to workspace"
        );
        assert_eq!(
            super::workspace_status(false, false, false, true),
            "Local draft"
        );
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod mode_navigation_tests {
    use super::*;
    use blitz_dom::{Document, DocumentConfig};
    use blitz_traits::events::{BlitzKeyEvent, KeyState, UiEvent};
    use dioxus_native::DioxusDocument;
    use std::{cell::Cell, rc::Rc};

    type TestSession = Rc<Cell<Option<Signal<Option<acheflow_media_api::access::Session>>>>>;

    fn hosted_app() -> Element {
        let session = use_signal(|| None);
        use_context::<TestSession>().set(Some(session));
        let access = crate::server_access::AccessState {
            session,
            error: use_signal(String::new),
        };
        use_context_provider(|| access);
        use_context_provider(|| crate::server_access::HostedInterface(true));
        let project = use_signal(crate::project::Workspace::default);
        let catalog = use_signal(|| {
            let mut catalog = crate::workspaces::Catalog::default();
            catalog.set_language(crate::localization::LanguagePreference::En);
            catalog
        });
        crate::localization::provide(catalog);
        rsx! {DashboardGate {project,catalog,language:"en",
            SidebarNavigation {options:views::builtins(None),active:selected(&views::builtins(None),None),current_page:"Live",
                onchange:move |_|{},onnavigate:move |_|{}}
            for name in crate::live::SECTIONS.into_iter().filter(|name|crate::live::section_allowed(name)) {
                span {"data-available-live-section":name}
            }
        }}
    }

    #[tokio::test]
    async fn hosted_interface_only_mounts_pairing_until_verified_and_applies_grants() {
        use acheflow_media_api::access::{Device, Session, User};
        let harness = TestSession::default();
        let mut doc = DioxusDocument::new(
            VirtualDom::new(hosted_app).with_root_context(harness.clone()),
            DocumentConfig::default(),
        );
        doc.initial_build();
        settle(&mut doc);
        assert!(exists(&doc, "#access-connect"));
        assert!(exists(&doc, "[aria-label='Interface language']"));
        assert!(!exists(&doc, "[data-section]"));
        assert!(!exists(&doc, "[data-available-live-section]"));

        let session_with = |grants: &[P]| Session {
            project_id: Default::default(),
            user: User {
                id: "test-user".into(),
                name: "Test user".into(),
            },
            server_id: "test-server".into(),
            device: Device {
                user_id: "test-user".into(),
                id: "test-device".into(),
                name: "Browser".into(),
                permissions: grants.iter().copied().collect(),
                expires_at_ms: u64::MAX,
            },
        };
        let mut session = harness.get().unwrap();
        session.set(Some(session_with(&[
            P::LiveMode,
            P::ModerationMode,
            P::StudioView,
            P::ChatRead,
            P::InteractiveView,
        ])));
        settle(&mut doc);
        assert!(!exists(&doc, "#access-connect"));
        assert!(exists(&doc, "[data-section=Overview]"));
        assert!(exists(&doc, "[data-section=Live]"));
        assert!(exists(&doc, "[data-section=Settings]"));
        assert!(!exists(&doc, "[data-section=Extensions]"));
        assert!(exists(&doc, "button[aria-label='Project view']"));
        for name in ["Analytics", "Studio", "Chat", "Interactive"] {
            assert!(exists(
                &doc,
                &format!("[data-available-live-section='{name}']")
            ));
        }
        for name in ["Sources", "Scenes", "Mixer", "Settings"] {
            assert!(!exists(
                &doc,
                &format!("[data-available-live-section='{name}']")
            ));
        }

        // A monitor can inspect audio without gaining scene or workspace editing.
        session.set(Some(session_with(&[
            P::LiveMode,
            P::StudioView,
            P::AudioMonitor,
        ])));
        settle(&mut doc);
        assert!(exists(&doc, "[data-available-live-section=Mixer]"));
        assert!(!exists(&doc, "[data-available-live-section=Scenes]"));
        session.set(Some(session_with(&[P::LiveMode, P::StudioView])));
        settle(&mut doc);
        assert!(!exists(&doc, "[data-available-live-section=Mixer]"));
        session.set(Some(session_with(&[
            P::LiveMode,
            P::StudioView,
            P::WorkspaceManage,
            P::MediaManage,
            P::ScenesManage,
            P::ExtensionsRun,
            P::ExtensionsConfigure,
        ])));
        settle(&mut doc);
        assert!(exists(&doc, "[data-available-live-section=Scenes]"));
        session.set(Some(session_with(&[
            P::ModerationMode,
            P::ChatRead,
            P::ChatDelete,
        ])));
        settle(&mut doc);
        assert!(exists(&doc, "[data-section=Moderation]"));
        assert!(!exists(
            &doc,
            "[data-section=Live], [data-section=Relay], .sidebar-mode"
        ));

        session.set(Some(session_with(&[P::RelayMode, P::RelayManage])));
        settle(&mut doc);
        assert!(exists(&doc, "[data-section=Relay]"));
        assert!(!exists(
            &doc,
            "[data-section=Live], [data-section=Moderation], .sidebar-mode"
        ));

        session.set(Some(session_with(&[P::ChatRead, P::ChatDelete])));
        settle(&mut doc);
        assert!(exists(&doc, "[data-section=Extensions]"));
        assert!(exists(&doc, "[data-available-live-section='Chat']"));

        session.set(Some(session_with(&[P::AccessManage])));
        settle(&mut doc);
        assert!(exists(&doc, "[data-section=Settings]"));
        assert!(!exists(
            &doc,
            "[data-section=Overview], [data-section=Live], [data-section=Extensions]"
        ));
        session.set(None);
        settle(&mut doc);
        assert!(exists(&doc, "#access-connect"));
        assert!(!exists(&doc, "[data-section]"));
    }

    fn app() -> Element {
        let mut preferred = use_signal(String::new);
        let mut page = use_signal(|| "Live");
        let options = views::builtins(None);
        let active = selected(&options, Some(&preferred()));
        rsx! {
            SidebarNavigation {options,active,current_page:page(),
                onchange:move|next:View|{preferred.set(next.id);page.set(next.page);},
                onnavigate:move|next|page.set(next)}
        }
    }

    #[tokio::test]
    async fn sidebar_shows_one_mode_page_and_allows_switching() {
        let mut doc = DioxusDocument::new(VirtualDom::new(app), DocumentConfig::default());
        doc.initial_build();
        settle(&mut doc);
        assert!(exists(&doc, "[data-section=Live][aria-current=page]"));
        assert!(!exists(&doc, "[data-section=Relay]"));

        let mut second = DioxusDocument::new(VirtualDom::new(app), DocumentConfig::default());
        second.initial_build();
        settle(&mut second);
        const MODE: &str = "button[aria-label='Project view']";
        const LIVE: &str = ".sidebar-mode [role=option]:first-child";
        const RELAY: &str = ".sidebar-mode [role=option]:nth-child(2)";
        const MODERATION: &str = ".sidebar-mode [role=option]:last-child";
        assert!(!exists(&doc, ".sidebar-mode [role=listbox]"));
        activate(&mut doc, MODE);
        activate(&mut doc, RELAY);
        assert!(exists(&doc, "[data-section=Relay][aria-current=page]"));
        assert!(!exists(&doc, "[data-section=Live]"));

        activate(&mut doc, MODE);
        assert!(!exists(&doc, &format!("{RELAY}[disabled]")));
        assert!(!exists(&doc, &format!("{MODERATION}[disabled]")));
        activate(&mut doc, MODERATION);
        assert!(exists(&doc, "[data-section=Moderation][aria-current=page]"));
        settle(&mut second);
        assert!(exists(&second, "[data-section=Live][aria-current=page]"));
        assert!(!exists(&doc, ".sidebar-mode [role=listbox]"));
        activate(&mut doc, MODE);
        activate(&mut doc, LIVE);
        assert!(exists(&doc, "[data-section=Live][aria-current=page]"));
    }

    fn settle(doc: &mut DioxusDocument) {
        while doc.poll(None) {}
        doc.inner.borrow_mut().resolve(0.);
    }

    fn exists(doc: &DioxusDocument, selector: &str) -> bool {
        doc.inner
            .borrow()
            .query_selector(selector)
            .unwrap()
            .is_some()
    }

    fn activate(doc: &mut DioxusDocument, selector: &str) {
        let target = doc
            .inner
            .borrow()
            .query_selector(selector)
            .unwrap()
            .unwrap();
        doc.inner.borrow_mut().set_focus_to(target);
        let mut event = BlitzKeyEvent {
            key: Key::Named(NamedKey::Enter),
            code: Code::Enter,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        };
        doc.handle_ui_event(UiEvent::KeyDown(event.clone()));
        event.state = KeyState::Released;
        doc.handle_ui_event(UiEvent::KeyUp(event));
        settle(doc);
    }
}

#[component]
fn HostSummary(project: Signal<crate::project::Workspace>) -> Element {
    let access = use_context::<crate::server_access::AccessState>();
    let session = access.session.read();
    let Some(session) = session.as_ref() else {
        return rsx! {};
    };
    let w = project.read();
    let target = acheflow_media_api::server_workspace::ProjectTarget {
        workspace_id: w.id.clone(),
        project_id: w.project_id.clone(),
    };
    let endpoint = crate::media::server_url(&w, "/api/server-membership/jobs/hosts").ok();
    rsx! {
        section {class:"panel", div {class:"padded",
            p {{tr("Workspace")}" · {w.name} ({w.id})"}
            p {{tr("Project")}" · {w.project_id}"}
            p {{tr("Connected server")}" · {session.server_id}"}
            if crate::server_access::allows_all(&P::WORKSPACE_MANAGEMENT) && let Some(endpoint)=endpoint {
                TaskHosts {key:"{session.server_id}/{session.device.id}/{w.id}/{w.project_id}/{endpoint}",endpoint,target}
            }
        }}
    }
}

#[derive(serde::Deserialize)]
struct HostJobs {
    owner: String,
    jobs: Option<Vec<Task>>,
}

#[derive(serde::Deserialize)]
struct Task {
    id: String,
    generation: String,
    health: String,
}

#[component]
fn TaskHosts(
    endpoint: String,
    target: acheflow_media_api::server_workspace::ProjectTarget,
) -> Element {
    let mut hosts = use_signal(|| None::<Vec<HostJobs>>);
    use_future(move || {
        let endpoint = endpoint.clone();
        let target = target.clone();
        async move {
            loop {
                let response = async {
                    let response = crate::server_access::request(reqwest::Method::POST, &endpoint)
                        .ok()?
                        .json(&target)
                        .timeout(std::time::Duration::from_secs(15))
                        .send()
                        .await
                        .ok()?
                        .error_for_status()
                        .ok()?;
                    response.json().await.ok()
                }
                .await;
                hosts.set(response);
                crate::scene_preview::pause(3000).await;
            }
        }
    });
    rsx! {
        h3 {{tr("Task hosts")}}
        if let Some(rows)=hosts.read().as_ref() {
            for row in rows {
                h4 {"{row.owner}"}
                if let Some(tasks)=&row.jobs {
                    if tasks.is_empty() {p {"—"}}
                    for task in tasks {p {"{task.id} · {task.generation} · {task.health}"}}
                } else {p {{tr("Unavailable")}}}
            }
        } else {p {{tr("Unavailable")}}}
    }
}

// Query each saved endpoint with its own credentials. Never forward the
// connected host's grant or accept its view of another host's permissions.
#[component]
fn OtherServerLoad(endpoint: String, workspace: String) -> Element {
    use acheflow_media_api::live::MediaTelemetry;
    let mut snapshot = use_signal(|| None::<MediaTelemetry>);
    use_future(move || {
        let endpoint = endpoint.clone();
        let url = format!("{endpoint}/api/live/telemetry");
        let workspace = workspace.clone();
        async move {
            crate::server_access::restore_session(format!("{endpoint}/api/access/session")).await;
            loop {
                let fresh = crate::server_access::get::<MediaTelemetry>(&url)
                    .await
                    .ok()
                    .filter(|t| {
                        t.workspace_id.as_ref() == Some(&workspace)
                            && t.load_host.is_some()
                            && !t.server_load.is_empty()
                    });
                snapshot.set(fresh);
                crate::scene_preview::pause(2000).await;
            }
        }
    });
    rsx! {
        if let Some(data) = snapshot.read().as_ref() && let Some(host) = &data.load_host {
            crate::live::ServerLoad {host:host.clone(),samples:data.server_load.clone()}
        }
    }
}
