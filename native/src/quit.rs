//! What runs when the app quits.

use gpui::{App, Context, Entity};

/// Calls `quit` on `view` when the app quits, and has GPUI wait (briefly) for
/// the future it returns. The view is held strongly: closing the window
/// quits, and would otherwise drop the view before this runs. It's kept
/// until the future ends, with the connections the future may need.
///
/// GPUI blocks the main thread while it waits, so the future must not wait on
/// a gpui task.
pub fn on_quit<T: 'static, Fut: Future<Output = ()> + 'static>(
    cx: &mut App,
    view: Entity<T>,
    mut quit: impl FnMut(&mut T, &mut Context<T>) -> Fut + 'static,
) {
    cx.on_app_quit(move |cx| {
        let done = view.update(cx, |v, cx| quit(v, cx));
        let view = view.clone();
        async move {
            done.await;
            drop(view);
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use gpui::{IntoElement, Render, TestAppContext, Window, div};

    use super::*;

    struct View;

    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui::test]
    fn runs_after_the_window_closed_and_waits_for_the_reply(cx: &mut TestAppContext) {
        // The reply comes from another thread, as relay-core's and a plugin's do.
        cx.executor().allow_parking();
        let saved = Arc::new(AtomicBool::new(false));
        let window = cx.add_window(|_, cx| {
            let view = cx.entity();
            let saved = saved.clone();
            on_quit(cx, view, move |_: &mut View, cx| {
                let (tx, rx) = async_channel::bounded(1);
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(20));
                    tx.send_blocking(()).ok();
                });
                let (saved, view) = (saved.clone(), cx.weak_entity());
                async move {
                    if rx.recv().await.is_ok() && view.upgrade().is_some() {
                        saved.store(true, Ordering::SeqCst);
                    }
                }
            });
            View
        });
        window.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        cx.update(|cx| cx.shutdown());
        assert!(saved.load(Ordering::SeqCst));
    }
}
