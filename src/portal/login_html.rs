use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{Attribute, QualName, parse_document};
use scraper::{ElementRef, Html, HtmlTreeSink, Selector};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;

type NodeId = <HtmlTreeSink as TreeSink>::Handle;

pub(super) struct LoginHtml {
    pub(super) document: Html,
    form_owners: HashMap<NodeId, NodeId>,
}

impl LoginHtml {
    pub(super) fn parse(html: &str) -> Self {
        parse_document(
            LoginTreeSink {
                inner: HtmlTreeSink::new(Html::new_document()),
                form_owners: RefCell::default(),
            },
            Default::default(),
        )
        .one(html)
    }

    pub(super) fn inputs<'a>(
        &'a self,
        form: ElementRef<'a>,
        selector: &'a Selector,
    ) -> impl Iterator<Item = ElementRef<'a>> {
        let id = form.value().id();
        self.document.select(selector).filter(move |input| {
            if let Some(owner) = input.value().attr("form") {
                return id == Some(owner);
            }
            self.form_owners.get(&input.id()).copied().or_else(|| {
                input
                    .ancestors()
                    .filter_map(ElementRef::wrap)
                    .find(|parent| parent.value().name() == "form")
                    .map(|parent| parent.id())
            }) == Some(form.id())
        })
    }
}

struct LoginTreeSink {
    inner: HtmlTreeSink,
    form_owners: RefCell<HashMap<NodeId, NodeId>>,
}

impl TreeSink for LoginTreeSink {
    type Handle = NodeId;
    type Output = LoginHtml;
    type ElemName<'a> = <HtmlTreeSink as TreeSink>::ElemName<'a>;

    fn finish(self) -> Self::Output {
        LoginHtml {
            document: self.inner.finish(),
            form_owners: self.form_owners.into_inner(),
        }
    }

    fn associate_with_form(&self, control: &NodeId, form: &NodeId, _: (&NodeId, Option<&NodeId>)) {
        self.form_owners.borrow_mut().insert(*control, *form);
    }

    fn parse_error(&self, msg: Cow<'static, str>) {
        self.inner.parse_error(msg);
    }
    fn get_document(&self) -> NodeId {
        self.inner.get_document()
    }
    fn elem_name<'a>(&'a self, target: &'a NodeId) -> Self::ElemName<'a> {
        self.inner.elem_name(target)
    }
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> NodeId {
        self.inner.create_element(name, attrs, flags)
    }
    fn create_comment(&self, text: StrTendril) -> NodeId {
        self.inner.create_comment(text)
    }
    fn create_pi(&self, target: StrTendril, data: StrTendril) -> NodeId {
        self.inner.create_pi(target, data)
    }
    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        self.inner.append(parent, child);
    }
    fn append_based_on_parent_node(
        &self,
        element: &NodeId,
        previous: &NodeId,
        child: NodeOrText<NodeId>,
    ) {
        self.inner
            .append_based_on_parent_node(element, previous, child);
    }
    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        self.inner
            .append_doctype_to_document(name, public_id, system_id);
    }
    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        self.inner.get_template_contents(target)
    }
    fn same_node(&self, left: &NodeId, right: &NodeId) -> bool {
        self.inner.same_node(left, right)
    }
    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.inner.set_quirks_mode(mode);
    }
    fn append_before_sibling(&self, sibling: &NodeId, child: NodeOrText<NodeId>) {
        self.inner.append_before_sibling(sibling, child);
    }
    fn add_attrs_if_missing(&self, target: &NodeId, attrs: Vec<Attribute>) {
        self.inner.add_attrs_if_missing(target, attrs);
    }
    fn remove_from_parent(&self, target: &NodeId) {
        self.inner.remove_from_parent(target);
    }
    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        self.inner.reparent_children(node, new_parent);
    }
}
