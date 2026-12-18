//! The building material a Provider's page runtime is made of.
//!
//! Every page that talks to a live session has to do the same work: deriving
//! the session root, maintaining the typed AFUI runtime across reconnects, correlating calls, replacing retained state,
//! replaying ordered events, writing an aria-live region, disabling controls
//! while something is in flight, debouncing a save around a base hash, and
//! warning before leaving with an unsaved edit.
//!
//! None of that is page behaviour. It is what page behaviour is written *in*,
//! and the boundary is unchanged by moving it here: a frontend still cannot
//! supply JavaScript, and this source only ever reaches a browser because a
//! Provider spliced it into its own trusted runtime.
//!
//! Deliberately not a framework. There is no template here, no DOM diff and no
//! store for page state; every text write is `textContent` and every element
//! comes from the caller. The one cache is `rows`: a bounded local copy of a
//! remote sequence, not application state. A primitive that needed a third-party library would not be
//! collected — it would be declined.

/// The kernel's JavaScript source, to concatenate ahead of a Provider's own
/// runtime.
///
/// It defines one lexical `afui` binding and writes nothing to `window`, so
/// place both inside a single function scope:
///
/// ```rust
/// # use agent_first_ui::page_kernel_source;
/// # fn example(nonce: &str, provider_runtime: &str) -> String {
/// format!(
///     "<script nonce=\"{nonce}\">(function(){{\n{}\n{provider_runtime}\n}})();</script>",
///     page_kernel_source(),
/// )
/// # }
/// ```
///
/// One kernel rather than a menu of separately includable pieces: every
/// primitive is built from the same session root, and a page that took three
/// of them would otherwise get three copies of that derivation. What a page
/// does not call costs it a few kilobytes over loopback, which is not a trade
/// worth splitting an API over.
#[must_use]
pub fn page_kernel_source() -> &'static str {
    concat!(
        include_str!("page_runtime/widgets.js"),
        include_str!("page_runtime/kernel.js")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kernel is spliced into a `<script>` element, so it must not be able
    /// to end one — and it must not reach for `window`, which is what keeps
    /// two pages on one origin from seeing each other's kernels.
    #[test]
    fn the_kernel_stays_inside_the_element_and_the_scope_it_is_spliced_into() {
        let source = page_kernel_source();
        assert!(
            !source.contains("</script"),
            "the kernel closes its element"
        );
        assert!(
            !source.contains("window.afui"),
            "the kernel must not publish itself as a global"
        );
        assert!(
            source.contains("const afui = (function ()"),
            "the kernel must define exactly one lexical binding"
        );
    }

    /// In any namespace shared with a Provider page, `afui` names are AFUI's.
    /// Everything the kernel writes into storage, the address or an element's
    /// attributes must carry that prefix, so a Provider's own names never
    /// collide with it.
    #[test]
    fn every_name_the_kernel_owns_in_a_shared_namespace_starts_with_afui() {
        let source = page_kernel_source();
        let owned = |name: &str| name.starts_with("afui");
        // Storage keys: the variable holding the name is built from a literal.
        for line in source.lines().filter(|line| line.contains("storageName =")) {
            let literal = line.split('\'').nth(1).expect("a storage name literal");
            assert!(
                owned(literal),
                "storage key {literal:?} must start with afui"
            );
        }
        // Storage writes go through those names only.
        for line in source
            .lines()
            .filter(|line| line.contains("Storage.setItem(") || line.contains("Storage.getItem("))
        {
            assert!(
                line.contains("(storageName"),
                "storage access must use an afui storageName: {line}"
            );
        }
        // The fragment is the page's own apart from the one-shot window key,
        // and the kernel never reads or writes a query parameter.
        assert!(!source.contains("searchParams.set"), "no query writes");
        for line in source
            .lines()
            .filter(|line| line.contains("const pattern = /"))
        {
            assert!(
                line.contains("afui-window="),
                "a fragment pattern must name an afui key: {line}"
            );
        }
        // Attributes: `data-*` and dataset writes.
        // `status()` writes `data-state` on purpose: that word is documented as
        // the Provider's own, written for it onto the Provider's element.
        for line in source.lines().filter(|line| line.contains("dataset.")) {
            let name = line.split("dataset.").nth(1).unwrap_or_default();
            assert!(
                name.starts_with("afui") || name.starts_with("state"),
                "dataset write must be afui-owned (or the Provider's data-state): {line}"
            );
        }
        for line in source.lines().filter(|line| line.contains("data-")) {
            for part in line.split("data-").skip(1) {
                assert!(
                    part.starts_with("afui") || part.starts_with("state"),
                    "data attribute must be afui-owned (or the Provider's data-state): {line}"
                );
            }
        }
    }

    /// Every URL the kernel builds is relative to the session root, which is
    /// what keeps a request under this session's own credential — and the
    /// reserved routes it names are the ones this crate actually answers.
    ///
    /// The bytes connection's route belongs on this list as much as the
    /// others: renaming it on the Rust side without the kernel would not break
    /// a build, it would make every byte read unreachable from every page.
    #[test]
    fn the_kernel_names_the_reserved_routes_this_crate_answers() {
        let source = page_kernel_source().replace("\\/", "/");
        for path in [
            crate::reserved::SESSION_RUNTIME_PATH,
            crate::reserved::SESSION_BYTES_SOCKET_PATH,
            crate::SESSION_END_PATH,
        ] {
            assert!(source.contains(path), "the kernel does not name `{path}`");
        }
    }

    /// The application icon reaches a page as `{{ afui.app_icon_path }}`, from
    /// the template environment. A second way to name it from JavaScript was
    /// exported here and called by nothing, which is a reserved path written
    /// down one more time than it is used.
    #[test]
    fn the_kernel_leaves_the_application_icon_to_the_template_global() {
        assert!(
            !page_kernel_source().contains(crate::APP_ICON_PATH),
            "the kernel names the icon route the page template already carries"
        );
    }

    /// A library that started writing markup would be deciding what a person
    /// sees. Every text write is `textContent`.
    #[test]
    fn the_kernel_never_writes_markup() {
        let source = page_kernel_source();
        for forbidden in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
        ] {
            assert!(!source.contains(forbidden), "the kernel uses {forbidden}");
        }
    }
}
