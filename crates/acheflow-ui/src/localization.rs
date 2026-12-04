use crate::workspaces::Catalog;
use dioxus_native::prelude::*;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::OnceLock};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LanguagePreference {
    En,
    Ru,
    #[default]
    #[serde(other)]
    System,
}

impl LanguagePreference {
    fn resolve(self, system: Language) -> Language {
        match self {
            Self::System => system,
            Self::En => Language::En,
            Self::Ru => Language::Ru,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Language {
    #[default]
    En,
    Ru,
}

impl Language {
    fn from_tag(tag: &str) -> Option<Self> {
        let primary = tag.trim().split(['-', '_', '.', '@']).next()?;
        if primary.eq_ignore_ascii_case("ru") {
            Some(Self::Ru)
        } else if primary.eq_ignore_ascii_case("en") {
            Some(Self::En)
        } else {
            None
        }
    }

    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ru => "ru",
        }
    }

    pub(crate) fn translate(self, source: &str) -> &str {
        match self {
            Self::En => source,
            Self::Ru => russian().get(source).map(String::as_str).unwrap_or(source),
        }
    }
}

fn russian() -> &'static HashMap<String, String> {
    static CATALOG: OnceLock<HashMap<String, String>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("localization/ru.json"))
            .expect("the embedded Russian translation catalog is valid")
    })
}

pub(crate) fn provide(catalog: Signal<Catalog>) -> Language {
    let system = use_hook(system_language);
    let language = use_memo(move || catalog.read().language().resolve(system));
    use_context_provider(|| language);
    let active = language();
    #[cfg(target_arch = "wasm32")]
    use_effect(move || {
        let active = language();
        if let Some(document) = web_sys::window().and_then(|window| window.document()) {
            if let Some(root) = document.document_element() {
                let _ = root.set_attribute("lang", active.tag());
            }
            document.set_title(active.translate("Acheflow · Dashboard"));
        }
    });
    active
}

pub(crate) fn current_language() -> Language {
    dioxus_core::Runtime::try_current()
        .and_then(|runtime| runtime.try_current_scope_id())
        .and_then(|_| try_consume_context::<Memo<Language>>())
        .map_or(Language::En, |language| language())
}

/// English source text is the catalog key and the fallback.
pub(crate) fn tr(source: &'static str) -> &'static str {
    current_language().translate(source)
}

/// Look up display text received from a client or extension without altering its source.
pub(crate) fn tr_text(source: impl AsRef<str>) -> String {
    current_language().translate(source.as_ref()).to_owned()
}

/// Substitutes positional slots, allowing translations to reorder arguments.
pub(crate) fn trf(source: &'static str, args: &[&dyn std::fmt::Display]) -> String {
    interpolate(tr(source), args)
}

fn interpolate(mut template: &str, args: &[&dyn std::fmt::Display]) -> String {
    use std::fmt::Write as _;

    let mut result = String::with_capacity(template.len());
    while let Some((before, rest)) = template.split_once('{') {
        result.push_str(before);
        let Some((slot, after)) = rest.split_once('}') else {
            result.push('{');
            template = rest;
            break;
        };
        if let Some(value) = slot.parse::<usize>().ok().and_then(|index| args.get(index)) {
            let _ = write!(result, "{value}");
        } else {
            result.push('{');
            result.push_str(slot);
            result.push('}');
        }
        template = after;
    }
    result.push_str(template);
    result
}

#[cfg(target_arch = "wasm32")]
fn system_language() -> Language {
    let Some(window) = web_sys::window() else {
        return Language::En;
    };
    let navigator = window.navigator();
    navigator
        .languages()
        .iter()
        .filter_map(|value| value.as_string())
        .chain(navigator.language())
        .find_map(|tag| Language::from_tag(&tag))
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn system_language() -> Language {
    objc2_foundation::NSLocale::preferredLanguages()
        .iter()
        .find_map(|tag| Language::from_tag(&tag.to_string()))
        .unwrap_or_default()
}

#[cfg(all(not(target_arch = "wasm32"), not(target_os = "macos")))]
fn system_language() -> Language {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|tag| !tag.trim().is_empty())
        .and_then(|tag| Language::from_tag(&tag))
        .unwrap_or_default()
}

#[component]
pub(crate) fn LanguageSettings(mut catalog: Signal<Catalog>) -> Element {
    let selected = catalog.read().language();
    rsx! {
        section {class:"panel",
            div {class:"panel-heading", h2 {{tr("Language")}}}
            div {class:"padded",
                div {class:"row",role:"group","aria-label":tr("Interface language"),
                    for (preference, label) in [
                        (LanguagePreference::System, tr("System language")),
                        (LanguagePreference::En, "English"),
                        (LanguagePreference::Ru, "Русский"),
                    ] {
                        button {r#type:"button",class:if preference==selected {"selected"} else {""},
                            "aria-pressed":(preference==selected).to_string(),
                            onclick:move |_| {
                                if catalog.peek().language() != preference {
                                    catalog.write().set_language(preference);
                                }
                            },
                            "{label}"
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::{Document, DocumentConfig};
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn resolves_system_variants_and_manual_overrides() {
        for tag in ["ru", "ru-RU", "ru_RU.UTF-8", " RU-By "] {
            assert_eq!(Language::from_tag(tag), Some(Language::Ru));
        }
        assert_eq!(Language::from_tag("en-GB"), Some(Language::En));
        assert_eq!(Language::from_tag("de-DE"), None);
        assert_eq!(Language::from_tag("rus"), None);
        assert_eq!(
            LanguagePreference::System.resolve(Language::Ru),
            Language::Ru
        );
        assert_eq!(LanguagePreference::En.resolve(Language::Ru), Language::En);
        assert_eq!(LanguagePreference::Ru.resolve(Language::En), Language::Ru);
    }

    #[test]
    fn catalog_falls_back_and_interpolation_preserves_argument_contents() {
        assert_eq!(Language::Ru.translate("Settings"), "Настройки");
        assert_eq!(
            Language::Ru.translate("An unknown message"),
            "An unknown message"
        );
        assert_eq!(Language::En.translate("Settings"), "Settings");
        assert_eq!(interpolate("{1} · {0} · {1}", &[&"{1}", &7]), "7 · {1} · 7");
    }

    #[tokio::test]
    async fn changing_the_preference_updates_mounted_components() {
        type CatalogSignal = Rc<Cell<Option<Signal<Catalog>>>>;

        fn app() -> Element {
            let catalog = use_signal(|| {
                let mut catalog = Catalog::default();
                catalog.set_language(LanguagePreference::En);
                catalog
            });
            use_context::<CatalogSignal>().set(Some(catalog));
            provide(catalog);
            rsx! { LanguageSettings {catalog} }
        }

        let catalog = CatalogSignal::default();
        let mut document = dioxus_native::DioxusDocument::new(
            VirtualDom::new(app).with_root_context(catalog.clone()),
            DocumentConfig::default(),
        );
        document.initial_build();
        let heading = |document: &dioxus_native::DioxusDocument| {
            let dom = document.inner.borrow();
            let id = dom.query_selector("h2").unwrap().unwrap();
            (id, dom.get_node(id).unwrap().text_content())
        };
        let (id, english) = heading(&document);
        assert_eq!(english, "Language");
        let mut catalog = catalog.get().unwrap();
        catalog.write().set_language(LanguagePreference::Ru);
        document.poll(None);
        assert_eq!(heading(&document), (id, "Язык".into()));
        catalog.write().set_language(LanguagePreference::En);
        document.poll(None);
        assert_eq!(heading(&document), (id, "Language".into()));
    }
}
