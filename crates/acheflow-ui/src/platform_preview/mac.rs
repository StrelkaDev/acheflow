use crate::{native_text_input::frame_in, scene_preview::pause, text_input::overlay_rect};
use dioxus_native::NodeHandle;
use objc2::{
    MainThreadMarker, MainThreadOnly, extern_class, extern_methods,
    rc::{Allocated, Retained},
};
use objc2_app_kit::{NSApplication, NSResponder, NSView};
use objc2_foundation::{NSObject, NSRect, NSString, NSURL};

// These bindings expose only the main-thread operations used by this isolated player.
extern_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WKWebViewConfiguration"]
    struct Configuration;
);
extern_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WKWebsiteDataStore"]
    struct WebsiteDataStore;
);
extern_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WKNavigation"]
    struct Navigation;
);
extern_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WKWebView"]
    struct WebView;
);

impl Configuration {
    extern_methods!(
        #[unsafe(method(new))]
        fn new(mtm: MainThreadMarker) -> Retained<Self>;

        #[unsafe(method(setWebsiteDataStore:))]
        fn set_store(&self, store: &WebsiteDataStore);
    );
}

impl WebsiteDataStore {
    extern_methods!(
        #[unsafe(method(nonPersistentDataStore))]
        fn non_persistent(mtm: MainThreadMarker) -> Retained<Self>;
    );
}

impl WebView {
    extern_methods!(
        #[unsafe(method(initWithFrame:configuration:))]
        fn init(this: Allocated<Self>, frame: NSRect, config: &Configuration) -> Retained<Self>;

        #[unsafe(method(loadHTMLString:baseURL:))]
        fn load_html(&self, html: &NSString, base: &NSURL) -> Option<Retained<Navigation>>;
    );
}

struct Player(Retained<WebView>);

impl Player {
    fn attach(url: &str, parent: &NSView, mtm: MainThreadMarker) -> Option<Self> {
        let config = Configuration::new(mtm);
        config.set_store(&WebsiteDataStore::non_persistent(mtm));
        let base = NSURL::URLWithString(&NSString::from_str("https://com.acheflow/"))?;
        let html = NSString::from_str(&super::player_document(url)?);
        let view = WebView::init(WebView::alloc(mtm), NSRect::ZERO, &config);
        view.load_html(&html, &base)?;
        view.setHidden(true);
        parent.addSubview(&view);
        Some(Self(view))
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.0.removeFromSuperview();
    }
}

pub(super) async fn render(handle: NodeHandle, url: &str) {
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    let Some(parent) = app
        .keyWindow()
        .or_else(|| app.mainWindow())
        .or_else(|| app.windows().iter().find(|window| window.isVisible()))
        .and_then(|window| window.contentView())
    else {
        return;
    };
    let Some(player) = Player::attach(url, &parent, main_thread) else {
        return;
    };
    loop {
        if let Some(rect) = overlay_rect(&handle) {
            let frame = frame_in(&parent, rect);
            if player.0.frame() != frame {
                player.0.setFrame(frame);
            }
            player.0.setHidden(false);
        } else {
            player.0.setHidden(true);
        }
        pause(33).await;
    }
}
