    use super::*;

    fn node(parent: Option<u32>, first_child: Option<u32>) -> CompiledNode {
        CompiledNode {
            kind: NodeKind::Element,
            parent,
            first_child,
            next_sibling: None,
            id: Cow::Borrowed(""),
            action: Cow::Borrowed(""),
            text: Cow::Borrowed(""),
            image: None,
            style: Arc::new(Style::default()),
            hover_style: None,
            active_style: None,
            focus_style: None,
        }
    }

    fn document(nodes: Vec<CompiledNode>) -> CompiledDocument {
        CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes,
        }
    }

    /// Node `i` is the first child of node `i - 1`; `parent` is set by `link`.
    fn chain(len: u32, link: bool) -> CompiledDocument {
        let nodes = (0..len)
            .map(|index| {
                let parent = (link && index > 0).then(|| index - 1);
                node(parent, (index + 1 < len).then_some(index + 1))
            })
            .collect();
        document(nodes)
    }

    #[test]
    fn long_first_child_chain_without_parent_links_is_rejected() {
        let error = chain(300, false).validate().expect_err("unlinked chain");
        assert!(error.contains("parent differs"), "{error}");
    }

    #[test]
    fn linked_chain_beyond_maximum_depth_is_rejected() {
        let error = chain(MAX_DOCUMENT_DEPTH + 2, true)
            .validate()
            .expect_err("too deep");
        assert!(error.contains("maximum document depth"), "{error}");
    }

    #[test]
    fn linked_chain_at_maximum_depth_is_accepted() {
        chain(MAX_DOCUMENT_DEPTH + 1, true)
            .validate()
            .expect("depth equal to the cap validates");
    }

    #[test]
    fn shared_child_is_rejected() {
        let mut nodes = vec![node(None, Some(1)), node(Some(0), None)];
        nodes[1].next_sibling = Some(1);
        let error = document(nodes).validate().expect_err("cycle");
        assert!(error.contains("more than once"), "{error}");
    }
