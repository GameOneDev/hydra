//! Every place that reads the Hydra Cloud subscription and needs the REAL
//! one, because only official Hydra provides the feature behind it. All other
//! readers take the synthetic subscription (see [`super::subscription`]) and
//! open for a self-hosted server. Fail-open risk: a new upstream gate opens
//! for self-hosted users silently, so after every upstream merge, check each
//! new subscription reader (`has_active_subscription`, `is_active`,
//! `subscription.expiresAt`, `has_subscription`) against this list. The merge
//! skill's `api_surface.py` reads it.

/// Which subscription a reader must use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    /// Only official Hydra provides it: `is_real_active` /
    /// `has_real_active_subscription`.
    Real,
}

/// One reader: the file, the function or expression, and why.
#[derive(Clone, Copy, Debug)]
pub struct Gate {
    pub file: &'static str,
    pub reader: &'static str,
    pub needs: Needs,
    pub why: &'static str,
}

pub const GATES: &[Gate] = &[
    Gate {
        file: "crates/hydra-gpui/src/screenshots/upload.rs",
        reader: "upload_quality(has_cloud_subscription)",
        needs: Needs::Real,
        why: "the CLOUD tier is stored by official Hydra; the server keeps HD copies itself",
    },
    Gate {
        file: "crates/hydra-gpui/src/screenshot_ui/review.rs",
        reader: "the 1080p option",
        needs: Needs::Real,
        why: "the CLOUD tier",
    },
    Gate {
        file: "crates/hydra-gpui/src/big_picture/pages/game/local_sidebar.rs",
        reader: "the 1080p option",
        needs: Needs::Real,
        why: "the CLOUD tier",
    },
    Gate {
        file: "crates/hydra-downloads/src/hosters/mod.rs",
        reader: "has_active_subscription",
        needs: Needs::Real,
        why: "VikingFile unlock uses Hydra's own hoster account",
    },
    Gate {
        file: "crates/hydra-gpui/src/game/download_flow.rs",
        reader: "ctx.subscription",
        needs: Needs::Real,
        why: "VikingFile repacks",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/recompilation/rom_sources.rs",
        reader: "ctx.subscription",
        needs: Needs::Real,
        why: "VikingFile repacks",
    },
    Gate {
        file: "crates/hydra-gpui/src/big_picture/modals/download_game/options.rs",
        reader: "subscription",
        needs: Needs::Real,
        why: "VikingFile repacks",
    },
    Gate {
        file: "crates/hydra-gpui/src/services/support.rs",
        reader: "support chat availability",
        needs: Needs::Real,
        why: "support is official Hydra's, for its subscribers",
    },
    Gate {
        file: "crates/hydra-core/src/support.rs",
        reader: "labels_for / identity subscription",
        needs: Needs::Real,
        why: "the support identity must not call a self-hosted user a paying subscriber",
    },
];

#[cfg(test)]
mod tests {
    use super::GATES;

    #[test]
    fn every_gate_names_a_file_in_the_workspace() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for gate in GATES {
            assert!(root.join(gate.file).is_file(), "{} is gone", gate.file);
        }
    }
}
