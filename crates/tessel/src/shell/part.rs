use super::*;

type Build = Rc<dyn Fn(&Shell, &mut Context<Shell>) -> AnyElement>;

pub(crate) static RENDERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) struct Part {
    key: &'static str,
    shell: WeakEntity<Shell>,
    build: Build,
    _watch: Subscription,
}

impl Render for Part {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        RENDERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let build = self.build.clone();
        super::hold(Some(self.key));
        let el = self.shell.update(cx, |s, cx| build(s, cx)).unwrap_or_else(|_| div().into_any_element());
        super::hold(None);
        div().size_full().child(el)
    }
}

impl Shell {
    pub(crate) fn part(&self, key: &'static str, cx: &mut Context<Self>, build: impl Fn(&Shell, &mut Context<Shell>) -> AnyElement + 'static) -> AnyElement {
        let build: Build = Rc::new(build);
        let found = self.parts.borrow().get(key).cloned();
        let part = match found {
            Some(p) => {
                p.update(cx, |p, _| p.build = build);
                p
            }
            None => {
                let shell = cx.entity();
                let p = cx.new(|cx| Part { key, _watch: cx.observe(&shell, |_, _, cx| cx.notify()), shell: shell.downgrade(), build });
                self.parts.borrow_mut().insert(key, p.clone());
                p
            }
        };
        div().relative().size_full().child(AnyView::from(part).cached(StyleRefinement::default().size_full())).child(super::held(key)).into_any_element()
    }
}
