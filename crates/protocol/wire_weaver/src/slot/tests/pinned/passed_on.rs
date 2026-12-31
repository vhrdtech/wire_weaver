//! `MountChanged` promises that nothing ran (SRV-129): the slot a request went into answers it, a method that ran and
//! uses a slot of its own doesn't.

use super::*;

/// A module with a slot of its own, which has another API than the one its view is for.
struct Uses {
    module: Arc<Module>,
    slot: SlotView<'static>,
    /// Requests go on into the slot, else a method that uses it does them.
    routes: bool,
}

impl Uses {
    fn new(routes: bool) -> Arc<Self> {
        let cell = Arc::new(MountCell::new());
        cell.mount(Module::new(8));
        Arc::new(Uses {
            module: Module::new(1),
            slot: SlotView::new(cell).for_tag(tag(9)),
            routes,
        })
    }
}

impl ByPath for Uses {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        None
    }

    fn request<'a>(
        &'a self,
        cx: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        Box::pin(async move {
            if self.routes {
                return self.slot.route(cx, path, op).await;
            }
            self.module.request(cx, path, op).await?;
            let written = self.slot.write(cx, &[0], vec![1]).await?;
            assert_eq!(written, crate::by_path::Written::Done);
            Ok(PathAnswer::Bytes(Vec::new()))
        })
    }
}

impl MountBackend for Uses {
    fn presence(&self) -> MountPresenceOwned {
        self.module.presence()
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        self.module.presence_changes()
    }
}

/// The error of a write through a view of a cell with `module`, without a hook and behind one.
fn errors(module: &Arc<Uses>) -> [Error; 2] {
    let hook = from_fn(|_: &CallContext, _: &Resource<'_>| Ok::<(), Denied>(()));
    let cell = Arc::new(MountCell::new());
    cell.mount(module.clone());
    let view = SlotView::new(cell).for_tag(tag(1));
    [view.clone(), view.__gated(&hook, Vec::new())]
        .map(|view| write(&view).expect_err("the slot inside has another API"))
}

#[test]
fn a_method_that_ran_never_answers_that_nothing_did() {
    let module = Uses::new(false);
    for error in errors(&module) {
        assert_eq!(error.kind(), ErrorKind::Unavailable);
        assert_eq!(MountChanged::of(&error), None);
        let source = std::error::Error::source(&error).expect("the other slot's");
        let changed = MountChanged::new(Some(tag(9)), Some(tag(8)));
        assert_eq!(source.downcast_ref(), Some(&changed));
    }
    assert_eq!(module.module.served(), 2, "it ran");
}

#[test]
fn a_slot_further_in_refuses_for_the_caller() {
    let module = Uses::new(true);
    for error in errors(&module) {
        let changed = MountChanged::new(Some(tag(9)), Some(tag(8)));
        assert_eq!(refused::<()>(Err(error)), changed);
    }
}
