use super::{Catalog, StorageStatus, Workspace, save};
use dioxus_core::Task;
use dioxus_native::prelude::*;
use std::rc::Rc;

const DEBOUNCE_MS: u32 = 400;

#[derive(Clone, Copy)]
pub(crate) struct FlushCatalog(pub Callback<()>);

pub(super) fn use_persistence(
    enabled: bool,
    project: Signal<Workspace>,
    catalog: Signal<Catalog>,
    status: Signal<StorageStatus>,
) {
    let writer = use_hook(|| Rc::new(Writer::new(enabled)));
    use_catalog_writer(enabled, project, catalog, status, writer);
}

fn use_catalog_writer(
    enabled: bool,
    project: Signal<Workspace>,
    catalog: Signal<Catalog>,
    mut status: Signal<StorageStatus>,
    writer: Rc<Writer>,
) {
    let mut pending = use_signal(|| None::<Task>);
    let snapshot = move || {
        let mut snapshot = catalog.peek().clone();
        snapshot.update(project.peek().clone());
        snapshot
    };
    let schedule = {
        let writer = writer.clone();
        move |immediate: bool| {
            if !enabled {
                return;
            }
            if let Some(task) = pending.write().take() {
                task.cancel();
            }
            let writer = writer.clone();
            // Submit a flush before the next reactive effect can cancel the timer.
            let writing = immediate.then(|| writer.write(snapshot()));
            pending.set(Some(spawn(async move {
                let result = if let Some(writing) = writing {
                    writing.await
                } else {
                    #[cfg(not(target_arch = "wasm32"))]
                    tokio::time::sleep(std::time::Duration::from_millis(DEBOUNCE_MS.into())).await;
                    #[cfg(target_arch = "wasm32")]
                    gloo_timers::future::TimeoutFuture::new(DEBOUNCE_MS).await;
                    writer.write(snapshot()).await
                };
                status.set(match result {
                    Ok(()) => StorageStatus::Saved,
                    Err(error) => StorageStatus::SaveFailed(error),
                });
            })));
        }
    };
    let debounce = schedule.clone();
    let flush = use_callback(move |()| schedule.clone()(true));
    use_context_provider(|| FlushCatalog(flush));
    use_effect(move || {
        // Subscribe without cloning the full catalog for every input event.
        let _catalog = catalog.read();
        debounce.clone()(false);
    });

    let flush_on_exit = move || {
        if enabled {
            // A final UI event may have changed the project before its effect ran.
            if let (Ok(catalog), Ok(project)) = (catalog.try_peek(), project.try_peek()) {
                let mut snapshot = catalog.clone();
                snapshot.update(project.clone());
                if let Err(error) = writer.flush(snapshot) {
                    #[cfg(not(target_arch = "wasm32"))]
                    eprintln!("Could not save workspace catalog on exit: {error}");
                    #[cfg(target_arch = "wasm32")]
                    if let Ok(mut status) = status.try_write() {
                        *status = StorageStatus::SaveFailed(error);
                    }
                }
            }
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    use_drop(flush_on_exit);
    #[cfg(target_arch = "wasm32")]
    use_pagehide(flush_on_exit);
}

#[cfg(not(target_arch = "wasm32"))]
type WriteResult = Result<(), String>;

#[cfg(not(target_arch = "wasm32"))]
struct Request {
    catalog: Catalog,
    reply: Reply,
}

#[cfg(not(target_arch = "wasm32"))]
enum Reply {
    Save(tokio::sync::oneshot::Sender<WriteResult>),
    Flush(std::sync::mpsc::SyncSender<WriteResult>),
}

#[cfg(not(target_arch = "wasm32"))]
struct Writer(Result<std::sync::mpsc::Sender<Request>, String>);

#[cfg(not(target_arch = "wasm32"))]
impl Writer {
    fn new(enabled: bool) -> Self {
        Self::with_save(enabled, save)
    }

    fn with_save(enabled: bool, save: impl Fn(&Catalog) -> WriteResult + Send + 'static) -> Self {
        if !enabled {
            return Self(Err("Workspace storage is unavailable".into()));
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        let started = std::thread::Builder::new()
            .name("workspace-catalog".into())
            .spawn(move || {
                let mut persisted = None;
                for Request { catalog, reply } in receiver {
                    let result = if persisted.as_ref() == Some(&catalog) {
                        Ok(())
                    } else {
                        let result = save(&catalog);
                        if result.is_ok() {
                            persisted = Some(catalog);
                        }
                        result
                    };
                    match reply {
                        Reply::Save(done) => {
                            let _ = done.send(result);
                        }
                        Reply::Flush(done) => {
                            let _ = done.send(result);
                        }
                    }
                }
            });
        Self(started.map(|_| sender).map_err(|error| error.to_string()))
    }

    fn send(&self, request: Request) -> WriteResult {
        self.0
            .as_ref()
            .map_err(Clone::clone)?
            .send(request)
            .map_err(|_| "Workspace catalog writer stopped".into())
    }

    fn write(&self, catalog: Catalog) -> impl Future<Output = WriteResult> + use<> {
        let (done, result) = tokio::sync::oneshot::channel();
        let sent = self.send(Request {
            catalog,
            reply: Reply::Save(done),
        });
        async move {
            sent?;
            result
                .await
                .map_err(|_| "Workspace catalog writer stopped")?
        }
    }

    fn flush(&self, catalog: Catalog) -> WriteResult {
        let (done, result) = std::sync::mpsc::sync_channel(1);
        self.send(Request {
            catalog,
            reply: Reply::Flush(done),
        })?;
        result
            .recv()
            .map_err(|_| "Workspace catalog writer stopped")?
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
struct Writer(std::cell::RefCell<Option<Catalog>>);

#[cfg(target_arch = "wasm32")]
impl Writer {
    fn new(_: bool) -> Self {
        Self::default()
    }

    fn write(&self, catalog: Catalog) -> std::future::Ready<Result<(), String>> {
        std::future::ready(self.flush(catalog))
    }

    fn flush(&self, catalog: Catalog) -> Result<(), String> {
        if self.0.borrow().as_ref() != Some(&catalog) {
            save(&catalog)?;
            self.0.replace(Some(catalog));
        }
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
fn use_pagehide(flush: impl FnMut() + 'static) {
    use wasm_bindgen::{JsCast, closure::Closure};

    struct Listener(web_sys::Window, Closure<dyn FnMut()>);

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = self
                .0
                .remove_event_listener_with_callback("pagehide", self.1.as_ref().unchecked_ref());
        }
    }

    use_hook(|| {
        let window = web_sys::window()?;
        let callback = Closure::new(flush);
        window
            .add_event_listener_with_callback("pagehide", callback.as_ref().unchecked_ref())
            .ok()?;
        Some(Rc::new(Listener(window, callback)))
    });
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use dioxus_core::VirtualDom;
    use std::{cell::Cell, time::Duration};
    use tokio::{sync::mpsc, time::timeout};

    struct Harness {
        writer: Rc<Writer>,
        project: Cell<Option<Signal<Workspace>>>,
        flush: Cell<Option<FlushCatalog>>,
    }

    fn app() -> Element {
        let harness = use_context::<Rc<Harness>>();
        let mut catalog = use_signal(Catalog::default);
        let project = use_signal(|| catalog.peek().current().clone());
        let status = use_signal(|| StorageStatus::Saved);
        use_effect(move || catalog.write().update(project.read().clone()));
        use_catalog_writer(true, project, catalog, status, harness.writer.clone());
        harness.project.set(Some(project));
        harness.flush.set(try_consume_context::<FlushCatalog>());
        rsx! {}
    }

    #[tokio::test]
    async fn catalog_edit_burst_flush_and_exit_keep_the_latest_snapshot() {
        let (writes, mut written) = mpsc::unbounded_channel();
        let ui_thread = std::thread::current().id();
        let harness = Rc::new(Harness {
            writer: Rc::new(Writer::with_save(true, move |catalog| {
                assert_ne!(ui_thread, std::thread::current().id());
                writes.send(catalog.current().name.clone()).unwrap();
                Ok(())
            })),
            project: Cell::new(None),
            flush: Cell::new(None),
        });
        let mut dom = VirtualDom::new(app).with_root_context(harness.clone());
        dom.rebuild_in_place();
        dom.render_immediate_to_vec();
        let mut project = harness.project.get().unwrap();

        for name in ["first edit", "last edit"] {
            project.write().name = name.into();
            dom.render_immediate_to_vec();
            assert!(written.try_recv().is_err());
        }

        // Driving the virtual DOM polls its timers and writer acknowledgements.
        let name = timeout(Duration::from_secs(2), async {
            loop {
                tokio::select! {
                    name = written.recv() => break name.unwrap(),
                    _ = dom.wait_for_work() => { dom.render_immediate_to_vec(); }
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(name, "last edit");

        project.write().name = "finished drag".into();
        dom.in_runtime(|| harness.flush.get().unwrap().0.call(()));
        assert_eq!(
            timeout(Duration::from_millis(300), written.recv())
                .await
                .unwrap()
                .unwrap(),
            "finished drag",
        );

        project.write().name = "final edit before exit".into();
        drop(dom);
        assert_eq!(written.try_recv().unwrap(), "final edit before exit");
    }

    #[tokio::test]
    async fn dropped_acknowledgement_keeps_order_and_failed_write_is_retried() {
        let (writes, mut written) = mpsc::unbounded_channel();
        let writer = Writer::with_save(true, move |catalog| {
            let name = catalog.current().name.clone();
            writes.send(name.clone()).unwrap();
            if name == "will fail" {
                Err("disk full".into())
            } else {
                Ok(())
            }
        });
        let catalog = |name: &str| {
            let mut catalog = Catalog::default();
            let mut project = catalog.current().clone();
            project.name = name.into();
            catalog.update(project);
            catalog
        };

        drop(writer.write(catalog("superseded")));
        assert_eq!(
            writer.write(catalog("will fail")).await,
            Err("disk full".into())
        );
        assert_eq!(writer.flush(catalog("will fail")), Err("disk full".into()));
        let latest = catalog("latest");
        writer.flush(latest.clone()).unwrap();
        writer.flush(latest).unwrap();
        let actual: Vec<_> = std::iter::from_fn(|| written.try_recv().ok()).collect();
        assert_eq!(actual, ["superseded", "will fail", "will fail", "latest"]);
    }
}
