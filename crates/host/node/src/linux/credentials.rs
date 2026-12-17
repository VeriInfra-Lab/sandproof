//! Bound launch credentials and immutable template validation.
use super::{
    ArtifactStamp, BTreeMap, CandidateVerification, CreateOptions, File, GuestSecret,
    HotFanoutTemplate, LaunchCredentialStatus, LinuxWorker, NodeResult, PathBuf, TemplateArtifact,
    TemplateBinding, artifact_file_digest, check_trusted_path, core, fs, hash_token,
    launch_observation,
};
use sandbox_runtime::{RuntimeError, WorkcheckpointKernel};
use sandproof_controller_service::application::LifecycleLaunchTarget;
use sandproof_protocol::checkpoint::host::InitialWorkspaceTarget;
use std::borrow::Cow;

const MEMCG_STABLE_REVISION: &str = "memcg-stable-v1";
const MEMCG_STABLE_ROOTFS_SHA256: &str =
    "4744e72567e92336955ca20017bd8977f0e8037dac26fb9ffc264d0eb5df1c5d";
const MEMCG_STABLE_ROOTFS_BYTES: u64 = 10_737_418_240;
const MEMCG_PREPARE_OBSERVE_REVISION: &str = "memcg-prepare-observe-v1";
const MEMCG_PREPARE_OBSERVE_ROOTFS_SHA256: &str =
    "1747e3c71bb1ed27f514978c796ec187a8b5be4b6113926d12bc6832c6c59ac4";

const MEMCG_RESTORE_DETAIL_REVISION: &str = "memcg-restore-detail-v1";
const MEMCG_RESTORE_DETAIL_ROOTFS_SHA256: &str =
    "32d8c46f646ee81a951cdaddc81389f01ae59346f9a13d95c655ec0f16391129";

const MEMCG_WORK_MODE_REVISION: &str = "memcg-work-mode-v1";
const MEMCG_FORK_FAULT_REVISION: &str = "stable-memcg-b-only-v7-fork-fault-v1";
const MEMCG_WORK_MODE_ROOTFS_SHA256: &str =
    "58aa20d6bd5e9d51d85c4d2d4d1302535d0a50091126ea55163093ff0991b6e5";

const MEMCG_SDK_REVISION: &str = "memcg-stable-sdk-v1";
const MEMCG_SDK_ROOTFS_SHA256: &str =
    "4bce228fa00026b44ef96c888226a526c71a98ecb0dfb2d02019ce863fc076bb";

const MEMCG_WHOLE_ROOT_TEMPLATE: &str = "wholecheckpoint";
const MEMCG_WHOLE_ROOT_REVISION: &str = "stable-memcg-v1";
const MEMCG_WHOLE_ROOT_ROOTFS_SHA256: &str =
    "bdaad5b6362f7a58347110ab762bc3531c4989a4dfe00d096b5805f2e749cb4a";

const MEMCG_WHOLE_ROOT_BOOT_REVISION: &str = "stable-memcg-boot-v2";
const MEMCG_WHOLE_ROOT_BOOT_ROOTFS_SHA256: &str =
    "e076f8333cf5e1bda7ad2ca2eada82627dba663f68824942bf53def4626026d5";

const MEMCG_WHOLE_ROOT_DEFAULTS_REVISION: &str = "stable-memcg-defaults-v3";

const MEMCG_WHOLE_ROOT_CAPTURE_DIAG_REVISION: &str = "stable-memcg-capture-diag-v4";
const MEMCG_WHOLE_ROOT_CAPTURE_DIAG_ROOTFS_SHA256: &str =
    "855e05eb7c37377e31fa5676da560d744cac8e81364f2195827fc38315c76c79";

const MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V5_REVISION: &str = "stable-memcg-capture-diag-v5";
const MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V5_ROOTFS_SHA256: &str =
    "1f217ee77c67a56174ffc67c14bf41236ef5c7ab2a6171248f69ca8fa0f74592";

const MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION: &str = "stable-memcg-capture-diag-v6";
const MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V6_ROOTFS_SHA256: &str =
    "d562cfeb400cf3dc7161ca604a7cf4568de0cf0a9fbc7c363d15d4f9cf40f9c1";

const MEMCG_WHOLE_ROOT_B_ONLY_V7_REVISION: &str = "stable-memcg-b-only-v7";
const MEMCG_WHOLE_ROOT_B_ONLY_V7_ROOTFS_SHA256: &str =
    "c9605880ff1734725da2342b8ed6daea7c0dfbc10ffcfb0ca030b753965dfb11";

const MEMCG_WHOLE_ROOT_GATE_C_REVISION: &str = "stable-memcg-gate-c-v2";
const MEMCG_WHOLE_ROOT_GATE_C_ROOTFS_SHA256: &str =
    "7d85af4251c3a3c6420e58aed76751903e441c81f800f7fa491b06ba507aff48";

const MEMCG_WHOLE_ROOT_GATE_C_V3_REVISION: &str = "stable-memcg-gate-c-v3";
const MEMCG_WHOLE_ROOT_GATE_C_V3_ROOTFS_SHA256: &str =
    "28bad31a2d2ca7697941c6fc1b76442c264b07a801d26bd0574c8f7014e1c721";

const MEMCG_WHOLE_ROOT_GATE_C_SELECTED_SAVE_REVISION: &str = "stable-memcg-gate-c-selected-save-v1";
const MEMCG_WHOLE_ROOT_GATE_C_SELECTED_SAVE_ROOTFS_SHA256: &str =
    "55c6972fdc7e529e74cc43b8e2dc8da0df46208c51475845810c92e6419aee7a";

const MEMCG_WHOLE_ROOT_FORK4_REVISION: &str = "stable-memcg-b-only-v7-fork4-v1";
const MEMCG_WHOLE_ROOT_FORK4_ROOTFS_SHA256: &str =
    "271d28af88271f1adfcdd6c829432e219e6c3ab9363075eb0b1df82608e0ea8e";

const MEMCG_WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION: &str = "stable-memcg-a-save-cleanup-r3";
const MEMCG_WHOLE_ROOT_A_SAVE_CLEANUP_R3_ROOTFS_SHA256: &str =
    "8e540288a4b8299f984892b8a322b941e8c403e666d9a7ddb781125a7e7ed486";
const MEMCG_SESSION_RESTORE_REVISION: &str = "stable-memcg-session-restore-v1";
const MEMCG_SESSION_RESTORE_ROOTFS_SHA256: &str =
    "5881b496d332c4889b7698f0f7838e1bb55d7513ea9e7fc7092f364ac8d4bf42";
const MEMCG_SESSION_RETIRE_SDK_REVISION: &str = "stable-memcg-session-retire-sdk-v1";
const MEMCG_SESSION_RETIRE_SDK_ROOTFS_SHA256: &str =
    "18424a2259afbb00eaeda487abbd30123fe0b4e5bcabbb4393697c29b421efcf";
const MEMCG_SESSION_ACTIVE_SDK_REVISION: &str = "stable-memcg-session-active-sdk-v1";
const MEMCG_SESSION_ACTIVE_SDK_ROOTFS_SHA256: &str =
    "808484c00b6487de6ead709ae604836a4ca2f280ff3a30efb62c78dc3f2135cc";
const MEMCG_SESSION_FENCED_RESUME_REVISION: &str = "stable-memcg-session-fenced-resume-v1";
const MEMCG_SESSION_FENCED_RESUME_ROOTFS_SHA256: &str =
    "bff3ff33359fb35be848aa3dc74ea6271efa26c4a3bd74cdf5293c535346a7a0";
const MEMCG_SESSION_FENCED_RESUME_V2_REVISION: &str = "stable-memcg-session-fenced-resume-v2";
const MEMCG_SESSION_FENCED_RESUME_V2_ROOTFS_SHA256: &str =
    "4c28940307e50ce0d3e67ab4c8d9def4ed39ac8a7ef0c54e558c02ceedf1a944";
const MEMCG_SESSION_FENCED_RESUME_V3_REVISION: &str = "stable-memcg-session-fenced-resume-v3";
const MEMCG_SESSION_FENCED_RESUME_V3_ROOTFS_SHA256: &str =
    "7c9b0be7e6a61ccd6ee9a1adb161e1425f72bb6688a218b12a759a889f4f691e";
const MEMCG_SELECTED_LISTENER_REVISION: &str = "stable-memcg-selected-listener-v1";
const MEMCG_SELECTED_LISTENER_ROOTFS_SHA256: &str =
    "b5efa3444531124cc0603cce31bed267988c81a925daf6d82c1409ef2a73719e";
const MEMCG_SELECTED_LISTENER_V2_REVISION: &str = "stable-memcg-selected-listener-v2";
const MEMCG_SELECTED_LISTENER_V2_ROOTFS_SHA256: &str =
    "29102c1d58812291f1a2fdbbc493587c6ff2c5493f405031cb227828c0c93790";
const MEMCG_SESSION_FREEZE_EVIDENCE_REVISION: &str = "stable-memcg-session-freeze-evidence-v1";
const MEMCG_SESSION_FREEZE_EVIDENCE_ROOTFS_SHA256: &str =
    "c153796737353658abaaa7fd454f9b51921161615c69c560837ff279bda83c4d";
const MEMCG_REPEAT_RESTORE_REVISION: &str = "stable-memcg-repeat-restore-v1";
const MEMCG_REPEAT_KEEP_TWO_REVISION: &str = "stable-memcg-repeat-keep2-v1";

fn is_whole_root_revision(revision: &str) -> bool {
    matches!(
        revision,
        MEMCG_WHOLE_ROOT_REVISION
            | MEMCG_WHOLE_ROOT_BOOT_REVISION
            | MEMCG_WHOLE_ROOT_DEFAULTS_REVISION
            | MEMCG_WHOLE_ROOT_CAPTURE_DIAG_REVISION
            | MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V5_REVISION
            | MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION
            | MEMCG_WHOLE_ROOT_B_ONLY_V7_REVISION
            | MEMCG_WHOLE_ROOT_GATE_C_REVISION
            | MEMCG_WHOLE_ROOT_GATE_C_V3_REVISION
            | MEMCG_WHOLE_ROOT_GATE_C_SELECTED_SAVE_REVISION
            | MEMCG_WHOLE_ROOT_FORK4_REVISION
            | MEMCG_WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION
            | MEMCG_FORK_FAULT_REVISION
            | MEMCG_SESSION_RESTORE_REVISION
            | MEMCG_SESSION_RETIRE_SDK_REVISION
            | MEMCG_SESSION_ACTIVE_SDK_REVISION
            | MEMCG_SESSION_FENCED_RESUME_REVISION
            | MEMCG_SESSION_FENCED_RESUME_V2_REVISION
            | MEMCG_SESSION_FENCED_RESUME_V3_REVISION
            | MEMCG_SELECTED_LISTENER_REVISION
            | MEMCG_SELECTED_LISTENER_V2_REVISION
            | MEMCG_SESSION_FREEZE_EVIDENCE_REVISION
            | MEMCG_REPEAT_RESTORE_REVISION
            | MEMCG_REPEAT_KEEP_TWO_REVISION
    )
}

fn memcg_rootfs(revision: &str) -> Option<&'static str> {
    match revision {
        MEMCG_WHOLE_ROOT_GATE_C_REVISION => Some(MEMCG_WHOLE_ROOT_GATE_C_ROOTFS_SHA256),
        MEMCG_WHOLE_ROOT_GATE_C_V3_REVISION => Some(MEMCG_WHOLE_ROOT_GATE_C_V3_ROOTFS_SHA256),
        MEMCG_WHOLE_ROOT_GATE_C_SELECTED_SAVE_REVISION => {
            Some(MEMCG_WHOLE_ROOT_GATE_C_SELECTED_SAVE_ROOTFS_SHA256)
        }
        MEMCG_SESSION_RESTORE_REVISION => Some(MEMCG_SESSION_RESTORE_ROOTFS_SHA256),
        MEMCG_SESSION_RETIRE_SDK_REVISION => Some(MEMCG_SESSION_RETIRE_SDK_ROOTFS_SHA256),
        MEMCG_SESSION_ACTIVE_SDK_REVISION => Some(MEMCG_SESSION_ACTIVE_SDK_ROOTFS_SHA256),
        MEMCG_SESSION_FENCED_RESUME_REVISION => Some(MEMCG_SESSION_FENCED_RESUME_ROOTFS_SHA256),
        MEMCG_SESSION_FENCED_RESUME_V2_REVISION => {
            Some(MEMCG_SESSION_FENCED_RESUME_V2_ROOTFS_SHA256)
        }
        MEMCG_SESSION_FENCED_RESUME_V3_REVISION => {
            Some(MEMCG_SESSION_FENCED_RESUME_V3_ROOTFS_SHA256)
        }
        MEMCG_SELECTED_LISTENER_REVISION => Some(MEMCG_SELECTED_LISTENER_ROOTFS_SHA256),
        MEMCG_SELECTED_LISTENER_V2_REVISION => Some(MEMCG_SELECTED_LISTENER_V2_ROOTFS_SHA256),
        MEMCG_SESSION_FREEZE_EVIDENCE_REVISION => Some(MEMCG_SESSION_FREEZE_EVIDENCE_ROOTFS_SHA256),
        MEMCG_WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION => {
            Some(MEMCG_WHOLE_ROOT_A_SAVE_CLEANUP_R3_ROOTFS_SHA256)
        }
        #[cfg(feature = "repeat-restore-acceptance")]
        MEMCG_REPEAT_RESTORE_REVISION => option_env!("SANDPROOF_REPEAT_RESTORE_ROOTFS_SHA256"),
        #[cfg(feature = "repeat-restore-acceptance")]
        MEMCG_REPEAT_KEEP_TWO_REVISION => option_env!("SANDPROOF_REPEAT_KEEP2_ROOTFS_SHA256"),
        MEMCG_WHOLE_ROOT_B_ONLY_V7_REVISION => Some(MEMCG_WHOLE_ROOT_B_ONLY_V7_ROOTFS_SHA256),
        MEMCG_WHOLE_ROOT_FORK4_REVISION => Some(MEMCG_WHOLE_ROOT_FORK4_ROOTFS_SHA256),
        MEMCG_STABLE_REVISION => Some(MEMCG_STABLE_ROOTFS_SHA256),
        MEMCG_PREPARE_OBSERVE_REVISION => Some(MEMCG_PREPARE_OBSERVE_ROOTFS_SHA256),
        MEMCG_RESTORE_DETAIL_REVISION => Some(MEMCG_RESTORE_DETAIL_ROOTFS_SHA256),
        MEMCG_WORK_MODE_REVISION => Some(MEMCG_WORK_MODE_ROOTFS_SHA256),
        #[cfg(feature = "fork-acceptance-fault")]
        MEMCG_FORK_FAULT_REVISION => option_env!("SANDPROOF_FORK_FAULT_ROOTFS_SHA256"),
        MEMCG_WHOLE_ROOT_REVISION => Some(MEMCG_WHOLE_ROOT_ROOTFS_SHA256),
        MEMCG_WHOLE_ROOT_CAPTURE_DIAG_REVISION => Some(MEMCG_WHOLE_ROOT_CAPTURE_DIAG_ROOTFS_SHA256),
        MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION => {
            Some(MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V6_ROOTFS_SHA256)
        }
        MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V5_REVISION => {
            Some(MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V5_ROOTFS_SHA256)
        }
        MEMCG_WHOLE_ROOT_BOOT_REVISION | MEMCG_WHOLE_ROOT_DEFAULTS_REVISION => {
            Some(MEMCG_WHOLE_ROOT_BOOT_ROOTFS_SHA256)
        }
        MEMCG_SDK_REVISION => Some(MEMCG_SDK_ROOTFS_SHA256),
        _ => None,
    }
}

fn initial_workspace<'a>(
    pin: Option<&HotFanoutTemplate>,
    target: Option<&'a InitialWorkspaceTarget>,
) -> NodeResult<Option<&'a InitialWorkspaceTarget>> {
    if pin.is_some_and(|pin| pin.checkpoint_bootstrap) {
        target
            .map(Some)
            .ok_or_else(|| "workspace requires its original accepted Create".into())
    } else {
        Ok(None)
    }
}

fn launch_targets<'a>(
    pin: Option<&HotFanoutTemplate>,
    target: &'a LifecycleLaunchTarget,
    generation: core::Generation,
) -> NodeResult<(
    Option<&'a InitialWorkspaceTarget>,
    Option<&'a sandproof_controller_service::capture::RestoreLaunchTarget>,
)> {
    match target {
        LifecycleLaunchTarget::Unmanaged => Ok((initial_workspace(pin, None)?, None)),
        LifecycleLaunchTarget::Create(workspace) => {
            Ok((initial_workspace(pin, Some(workspace))?, None))
        }
        LifecycleLaunchTarget::Resume(restore) => {
            if restore.generation() != generation {
                return Err("restore launch target belongs to another generation".into());
            }
            let restored = pin.is_some_and(|pin| pin.checkpoint_bootstrap);
            Ok((None, restored.then_some(restore)))
        }
    }
}

fn protected_boot_template<'a>(
    template: Option<&'a TemplateBinding>,
    workspace: Option<&InitialWorkspaceTarget>,
    primary: Option<&HotFanoutTemplate>,
    retained: &[HotFanoutTemplate],
) -> NodeResult<Option<Cow<'a, TemplateBinding>>> {
    let (Some(template), Some(workspace)) = (template, workspace) else {
        return Ok(template.map(Cow::Borrowed));
    };
    let pins = || {
        primary
            .into_iter()
            .chain(retained)
            .filter(|pin| pin.checkpoint_bootstrap)
    };
    if template.owner.is_none() || pins().next().is_none() {
        return Ok(Some(Cow::Borrowed(template)));
    }
    let owner = workspace.create.owner.as_str().parse::<u64>()?;
    if template.owner == Some(owner) {
        return Ok(Some(Cow::Borrowed(template)));
    }

    // The stored descriptor remains the native owner's admission authority.
    // Only the originally approved complete public descriptor selects a boot pin.
    let mut original = template.clone();
    original.owner = Some(owner);
    let original_digest = original
        .canonical_digest()
        .map_err(|_| "invalid original launch descriptor")?;
    if pins().any(|pin| pin.descriptor_digest == original_digest) {
        return Ok(Some(Cow::Owned(original)));
    }
    let admitted_digest = template
        .canonical_digest()
        .map_err(|_| "invalid admitted launch descriptor")?;
    if pins().any(|pin| pin.descriptor_digest == admitted_digest) {
        return Err("protected boot approval belongs to a different public owner".into());
    }
    Ok(Some(Cow::Borrowed(template)))
}

fn lifecycle_boot_pin<'a>(
    options: &CreateOptions,
    target: &LifecycleLaunchTarget,
    local_owner: core::TenantId,
    primary: Option<&'a HotFanoutTemplate>,
    retained: &'a [HotFanoutTemplate],
) -> NodeResult<Option<&'a HotFanoutTemplate>> {
    let workspace = match target {
        LifecycleLaunchTarget::Create(workspace) => Some(workspace),
        LifecycleLaunchTarget::Resume(restore) => Some(restore.original_workspace()),
        LifecycleLaunchTarget::Unmanaged => None,
    };
    let template =
        protected_boot_template(options.template.as_ref(), workspace, primary, retained)?;
    let pin = approved_deployment_template(primary, retained, template.as_deref())?;
    if pin.is_some_and(|pin| pin.checkpoint_bootstrap)
        && workspace.is_some()
        && options
            .template
            .as_ref()
            .and_then(|template| template.owner)
            .is_some_and(|owner| owner != local_owner.0)
    {
        return Err("launch template owner differs from the occupied slot".into());
    }
    Ok(pin)
}

impl GuestSecret {
    pub(super) fn boot_template(&self) -> NodeResult<Option<Cow<'_, TemplateBinding>>> {
        let workspace = self.workspace.as_ref().or_else(|| {
            self.restore_target
                .as_ref()
                .map(sandproof_controller_service::capture::RestoreLaunchTarget::original_workspace)
        });
        protected_boot_template(
            self.template.as_ref(),
            workspace,
            self.hot_fanout.as_ref(),
            &[],
        )
    }
}

fn confirm_deployment_boot_pin<'a>(
    secret: &'a GuestSecret,
    primary: Option<&HotFanoutTemplate>,
    retained: &[HotFanoutTemplate],
) -> NodeResult<Option<&'a HotFanoutTemplate>> {
    let Some(accepted) = secret.hot_fanout.as_ref() else {
        return Ok(None);
    };
    let template = secret.boot_template()?;
    if approved_deployment_template(primary, retained, template.as_deref())? != Some(accepted) {
        return Err("original hot fan-out template approval changed".into());
    }
    Ok(Some(accepted))
}

fn launch_secret(
    pin: Option<&HotFanoutTemplate>,
    target: &sandproof_controller_service::application::LifecycleLaunchTarget,
    generation: core::Generation,
    token: &str,
    options: &CreateOptions,
) -> NodeResult<GuestSecret> {
    let (workspace, restore_target) = launch_targets(pin, target, generation)?;
    Ok(GuestSecret {
        generation,
        token: token.to_owned(),
        sha512: hash_token(token),
        env_vars: options.env_vars.clone(),
        template: options.template.clone(),
        hot_fanout: pin.cloned(),
        workspace: workspace.cloned(),
        restore_target: restore_target.cloned(),
    })
}

pub(super) fn secret_file_name(
    namespace: &str,
    sandbox: core::SandboxId,
    generation: core::Generation,
) -> String {
    format!("sb-{namespace}-{}-{generation}", sandbox.0)
}

fn approved_hot_template<'a>(
    configured: Option<&'a HotFanoutTemplate>,
    template: Option<&TemplateBinding>,
) -> NodeResult<Option<&'a HotFanoutTemplate>> {
    let (Some(pin), Some(template)) = (configured, template) else {
        workcheckpoint_boot(configured, template)?;
        return Ok(None);
    };
    let digest = template
        .canonical_digest()
        .map_err(|_| "invalid protected template descriptor")?;
    if digest != pin.descriptor_digest {
        if template.template_id == MEMCG_WHOLE_ROOT_TEMPLATE
            || template.template_id == "workcheckpoint"
                && (pin.checkpoint_bootstrap || memcg_rootfs(&template.revision).is_some())
        {
            return Err("workcheckpoint differs from the approved descriptor".into());
        }
        return Ok(None);
    }
    if !pin.is_valid()
        || template.guest.is_some()
        || template.envd_version != "0.9.0"
        || template
            .startup
            .as_ref()
            .is_some_and(|startup| !startup.argv.is_empty())
    {
        return Err("unsupported hot fan-out template descriptor".into());
    }
    workcheckpoint_boot(Some(pin), Some(template))?;
    Ok(Some(pin))
}

fn approved_deployment_template<'a>(
    primary: Option<&'a HotFanoutTemplate>,
    retained: &'a [HotFanoutTemplate],
    template: Option<&TemplateBinding>,
) -> NodeResult<Option<&'a HotFanoutTemplate>> {
    let mut approved = primary;
    if let Some(template) = template.filter(|_| !retained.is_empty()) {
        let digest = template
            .canonical_digest()
            .map_err(|_| "invalid protected template descriptor")?;
        if let Some(pin) = retained.iter().find(|pin| pin.descriptor_digest == digest) {
            approved = Some(pin);
        }
    }
    approved_hot_template(approved, template)
}

// Only the sealed Gate C parent implements the original-listener freeze and
// rebind protocol. The launch pin must still be the deployed approval for the
// same descriptor. This check alone supplies no freeze or capture authority.
pub(super) fn check_persistent_unload_parent(
    primary: Option<&HotFanoutTemplate>,
    retained: &[HotFanoutTemplate],
    accepted: Option<&HotFanoutTemplate>,
    template: Option<&TemplateBinding>,
) -> NodeResult<bool> {
    let Some(accepted) = accepted else {
        return Ok(false);
    };
    if !template.is_some_and(|template| {
        template.template_id == MEMCG_WHOLE_ROOT_TEMPLATE
            && matches!(
                template.revision.as_str(),
                MEMCG_WHOLE_ROOT_GATE_C_REVISION
                    | MEMCG_WHOLE_ROOT_GATE_C_V3_REVISION
                    | MEMCG_WHOLE_ROOT_GATE_C_SELECTED_SAVE_REVISION
            )
    }) {
        return Err("persistent unload is not enabled for hot fan-out parents".into());
    }
    if approved_deployment_template(primary, retained, template)? != Some(accepted) {
        return Err("original Gate C persistent-unload approval changed".into());
    }
    Ok(true)
}

pub(super) fn workcheckpoint_boot(
    pin: Option<&HotFanoutTemplate>,
    template: Option<&TemplateBinding>,
) -> NodeResult<(bool, Option<WorkcheckpointKernel>)> {
    let Some(template) = template.filter(|template| {
        matches!(
            template.template_id.as_str(),
            "workcheckpoint" | MEMCG_WHOLE_ROOT_TEMPLATE
        )
    }) else {
        return Ok((false, None));
    };
    if template.revision == MEMCG_FORK_FAULT_REVISION && memcg_rootfs(&template.revision).is_none()
    {
        return Err("partial-start requires its separately pinned acceptance runner".into());
    }
    if matches!(
        template.revision.as_str(),
        MEMCG_REPEAT_RESTORE_REVISION | MEMCG_REPEAT_KEEP_TWO_REVISION
    ) && memcg_rootfs(&template.revision).is_none()
    {
        return Err("repeat Restore trials require their separately pinned acceptance host".into());
    }
    if (template.template_id == MEMCG_WHOLE_ROOT_TEMPLATE)
        != (is_whole_root_revision(&template.revision))
    {
        return Err("whole-root template and revision require their exact pair".into());
    }
    if matches!(
        template.revision.as_str(),
        MEMCG_WHOLE_ROOT_DEFAULTS_REVISION
            | MEMCG_WHOLE_ROOT_CAPTURE_DIAG_REVISION
            | MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V5_REVISION
            | MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION
            | MEMCG_WHOLE_ROOT_B_ONLY_V7_REVISION
            | MEMCG_WHOLE_ROOT_GATE_C_REVISION
            | MEMCG_WHOLE_ROOT_GATE_C_V3_REVISION
            | MEMCG_WHOLE_ROOT_GATE_C_SELECTED_SAVE_REVISION
            | MEMCG_WHOLE_ROOT_FORK4_REVISION
            | MEMCG_WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION
            | MEMCG_FORK_FAULT_REVISION
            | MEMCG_SESSION_RESTORE_REVISION
            | MEMCG_SESSION_RETIRE_SDK_REVISION
            | MEMCG_SESSION_ACTIVE_SDK_REVISION
            | MEMCG_SESSION_FENCED_RESUME_REVISION
            | MEMCG_SESSION_FENCED_RESUME_V2_REVISION
            | MEMCG_SESSION_FENCED_RESUME_V3_REVISION
            | MEMCG_SELECTED_LISTENER_REVISION
            | MEMCG_SELECTED_LISTENER_V2_REVISION
            | MEMCG_SESSION_FREEZE_EVIDENCE_REVISION
            | MEMCG_REPEAT_RESTORE_REVISION
            | MEMCG_REPEAT_KEEP_TWO_REVISION
    ) && !template.startup.as_ref().is_some_and(|startup| {
        startup.user == "ubuntu"
            && startup.workdir == "/home/ubuntu"
            && startup.env_vars.is_empty()
            && startup.argv.is_empty()
    }) {
        return Err("whole-root descriptor requires the sealed SDK defaults".into());
    }
    let kernel = if let Some(rootfs_sha256) = memcg_rootfs(&template.revision) {
        let pin = pin
            .filter(|pin| pin.checkpoint_bootstrap && pin.is_valid())
            .ok_or("workcheckpoint MEMCG requires a protected template registration")?;
        if template.revision == MEMCG_WHOLE_ROOT_FORK4_REVISION && pin.max_branches != 4 {
            return Err("whole-root Fork(4) requires the sealed four-branch registration".into());
        }
        if (is_whole_root_revision(&template.revision)
            && pin
                .checkpoint_scope
                .as_ref()
                .map(sandproof_protocol::ResourceId::as_str)
                != Some("training-whole-root-v1"))
            || template.canonical_digest().ok() != Some(pin.descriptor_digest)
            || template.rootfs.sha256 != rootfs_sha256
            || template.rootfs.size_bytes != MEMCG_STABLE_ROOTFS_BYTES
        {
            return Err("workcheckpoint MEMCG requires the registered stable rootfs".into());
        }
        Some(WorkcheckpointKernel::MemcgStableV1)
    } else if pin.is_some_and(|pin| pin.checkpoint_bootstrap) {
        None
    } else {
        return Ok((false, None));
    };
    let (sha256, bytes) = kernel.map_or(
        (
            sandbox_runtime::WORKCHECKPOINT_LEGACY_KERNEL_SHA256,
            sandbox_runtime::WORKCHECKPOINT_LEGACY_KERNEL_BYTES,
        ),
        WorkcheckpointKernel::identity,
    );
    if template.kernel.sha256 != sha256 || template.kernel.size_bytes != bytes {
        return Err("workcheckpoint legacy MMIO requires the approved kernel identity".into());
    }
    Ok((true, kernel))
}

impl LinuxWorker {
    pub(super) fn persistent_unload_parent(&self, secret: &GuestSecret) -> NodeResult<bool> {
        let template = secret.boot_template()?;
        check_persistent_unload_parent(
            self.config.hot_fanout_template.as_ref(),
            &self.config.retained_hot_fanout_templates,
            secret.hot_fanout.as_ref(),
            template.as_deref(),
        )
    }

    /// Revalidate the accepted generation against the current protected
    /// `workcheckpoint` approval before deriving snapshot compatibility.
    pub(super) fn require_checkpoint_snapshot_pin(&self, secret: &GuestSecret) -> NodeResult<bool> {
        let boot_template = secret.boot_template()?;
        let template = boot_template.as_deref();
        let accepted = workcheckpoint_boot(secret.hot_fanout.as_ref(), template)?;
        let protected = template.is_some_and(|binding| binding.template_id == "workcheckpoint")
            && self
                .config
                .hot_fanout_template
                .as_ref()
                .is_some_and(|pin| pin.checkpoint_bootstrap);
        if !accepted.0 && !protected {
            return Ok(false);
        }
        let pin = self
            .require_hot_fanout_pin(secret)?
            .ok_or("workcheckpoint snapshot lacks its original protected template")?;
        if !accepted.0 || workcheckpoint_boot(Some(pin), template)? != accepted {
            return Err("workcheckpoint snapshot boot approval changed".into());
        }
        Ok(true)
    }

    /// Create the root-only credential for one already bound native generation.
    /// The caller must use a CSPRNG and not log or pass the token in argv.
    /// # Errors
    /// Rejects reuse, malformed tokens, or a hash computation failure.
    pub fn put_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
    ) -> NodeResult<()> {
        self.put_launch_secret(sandbox, generation, token, &BTreeMap::new())
    }

    /// Store the exact creation environment in the same root-only record as
    /// the token. The original position is bound before this record; the VM
    /// cannot be booted until the same generation's credential is registered.
    /// # Errors
    /// Rejects reuse, invalid variables or an unsafe credential location.
    pub fn put_launch_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
        env_vars: &BTreeMap<String, String>,
    ) -> NodeResult<()> {
        self.put_bound_launch_secret(
            sandbox,
            generation,
            token,
            &CreateOptions {
                env_vars: env_vars.clone(),
                ..CreateOptions::default()
            },
        )
    }

    /// Persist the exact admitted prebuilt template with the launch credential.
    /// # Errors
    /// Rejects invalid artifacts, credentials, configuration or record reuse.
    pub fn put_bound_launch_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
        options: &CreateOptions,
    ) -> NodeResult<()> {
        self.put_lifecycle_launch_secret(
            sandbox,
            generation,
            token,
            options,
            &sandproof_controller_service::application::LifecycleLaunchTarget::Unmanaged,
        )
    }

    pub(crate) fn put_lifecycle_launch_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        token: &str,
        options: &CreateOptions,
        target: &sandproof_controller_service::application::LifecycleLaunchTarget,
    ) -> NodeResult<()> {
        let context = self.credential_context(sandbox, generation)?;
        options.validate()?;
        if let Some(template) = &options.template {
            self.validate_template(template)?;
        }
        let env_vars = &options.env_vars;
        if token.len() < 32
            || token.len() > 128
            || !token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        {
            return Err("invalid guest access token shape".into());
        }
        if env_vars.iter().any(|(key, value)| {
            key.is_empty() || key.contains('=') || key.contains('\0') || value.contains('\0')
        }) {
            return Err("invalid guest initialization variable".into());
        }
        let hot_fanout = lifecycle_boot_pin(
            options,
            target,
            context.binding.owner,
            self.config.hot_fanout_template.as_ref(),
            &self.config.retained_hot_fanout_templates,
        )?;
        let value = launch_secret(hot_fanout, target, generation, token, options)?;
        let path = self.secret_path(sandbox, generation);
        self.write_node_json(&path, &value)
    }

    /// Read a credential only for the authenticated API response or worker.
    /// # Errors
    /// Rejects a missing or malformed stored secret.
    pub fn token_for(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> NodeResult<String> {
        self.credential_context(sandbox, generation)?;
        Ok(self.secret(sandbox, generation)?.token)
    }

    /// A missing secret is distinguishable from a malformed or untrusted one.
    /// # Errors
    /// Refuses to treat a corrupt credential as safe to replace.
    pub fn has_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> NodeResult<bool> {
        self.credential_context(sandbox, generation)?;
        self.has_secret_record(sandbox, generation)
    }

    pub(super) fn has_secret_record(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> NodeResult<bool> {
        let path = self.secret_path(sandbox, generation);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
            Ok(_) => {
                self.sync_node_record(&path)?;
                self.secret(sandbox, generation)?;
                Ok(true)
            }
        }
    }

    /// A present but mismatched initialization record cannot be reused after
    /// a controller restart; that would start the VM with the wrong inputs.
    /// # Errors
    /// Rejects unreadable, malformed or mismatched stored data.
    pub fn has_launch_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        env_vars: &BTreeMap<String, String>,
    ) -> NodeResult<bool> {
        if !self.has_secret(sandbox, generation)? {
            return Ok(false);
        }
        if self.secret(sandbox, generation)?.env_vars != *env_vars {
            return Err("stored guest initialization differs from admitted create".into());
        }
        Ok(true)
    }

    /// # Errors
    /// A mismatched descriptor is not permission to replace or relaunch a VM.
    pub fn has_bound_launch_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        options: &CreateOptions,
    ) -> NodeResult<bool> {
        Ok(self
            .bound_launch_secret(sandbox, generation, options)?
            .is_some())
    }

    pub(crate) fn has_lifecycle_launch_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        options: &CreateOptions,
        target: &sandproof_controller_service::application::LifecycleLaunchTarget,
    ) -> NodeResult<bool> {
        let Some(stored) = self.bound_launch_secret(sandbox, generation, options)? else {
            return Ok(false);
        };
        let (workspace, restore) =
            launch_targets(self.require_hot_fanout_pin(&stored)?, target, generation)?;
        if workspace != stored.workspace.as_ref() || restore != stored.restore_target.as_ref() {
            return Err("stored credential differs from the original launch target".into());
        }
        Ok(true)
    }

    fn bound_launch_secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        options: &CreateOptions,
    ) -> NodeResult<Option<GuestSecret>> {
        if !self.has_secret(sandbox, generation)? {
            return Ok(None);
        }
        let stored = self.secret(sandbox, generation)?;
        if stored.env_vars != options.env_vars || stored.template != options.template {
            return Err("stored template or initialization differs from admitted create".into());
        }
        self.require_hot_fanout_pin(&stored)?;
        Ok(Some(stored))
    }

    /// Classify only a target credential fault after its original index binding
    /// and physical resources have been checked by the caller. This is not
    /// authentication, permission to replace a secret, or cleanup evidence.
    /// # Errors
    /// Untrusted paths and changed launch configuration remain global errors.
    pub fn audit_launch_credential(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
        options: &CreateOptions,
        original_digest: &[u8; 32],
    ) -> NodeResult<LaunchCredentialStatus> {
        launch_observation::credential_status(
            &self.secret_path(sandbox, generation),
            generation,
            options,
            original_digest,
            |stored| self.require_hot_fanout_pin(stored).map(|_| ()),
        )
    }

    /// Read the approved checkpoint bound to an existing local generation.
    /// Header fields and caller-supplied template aliases cannot select it.
    /// # Errors
    /// Rejects an unknown generation or replaced protected approval.
    pub fn hot_fanout_template_for_generation(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> NodeResult<Option<HotFanoutTemplate>> {
        self.credential_context(sandbox, generation)?;
        let secret = self.secret(sandbox, generation)?;
        Ok(self.require_hot_fanout_pin(&secret)?.cloned())
    }

    pub(super) fn require_hot_fanout_pin<'a>(
        &self,
        secret: &'a GuestSecret,
    ) -> NodeResult<Option<&'a HotFanoutTemplate>> {
        confirm_deployment_boot_pin(
            secret,
            self.config.hot_fanout_template.as_ref(),
            &self.config.retained_hot_fanout_templates,
        )
    }

    /// Check protected inputs and cgroup limits before controller admission.
    /// # Errors
    /// Rejects missing, modified or untrusted artifacts and unavailable host limits.
    pub fn validate_template(&self, template: &TemplateBinding) -> NodeResult<()> {
        if !template.is_valid() {
            return Err("invalid template descriptor".into());
        }
        self.validate_artifact(&template.kernel)?;
        self.validate_artifact(&template.rootfs)?;
        let mut resources = self
            .config
            .host_resources
            .clone()
            .ok_or("templates require explicit host resources")?;
        resources.memory_max_bytes = template.resources.host_memory_bytes;
        resources.validate(template.resources.memory_mib)?;
        Ok(())
    }

    /// Reuse completed registry hashes only for unchanged, trusted sealed files.
    /// Missing/stale evidence leaves the normal node cache/hash checks in place.
    pub fn cache_candidate_verification(
        &self,
        template: &TemplateBinding,
        verification: &CandidateVerification,
    ) {
        for artifact in [&template.kernel, &template.rootfs] {
            let Ok(stamp) = ArtifactStamp::read(artifact) else {
                continue;
            };
            if verification.matches(artifact)
                && ArtifactStamp::read(artifact).is_ok_and(|current| current == stamp)
            {
                let Ok(mut cache) = self.validated_artifacts.lock() else {
                    return;
                };
                cache.insert(artifact.path.clone(), stamp);
            }
        }
    }

    pub(super) fn validate_artifact(&self, artifact: &TemplateArtifact) -> NodeResult<()> {
        self.validate_artifact_with(artifact, artifact_file_digest)
    }

    pub(super) fn verify_cold_rootfs(
        &self,
        artifact: &TemplateArtifact,
        disk: &File,
    ) -> Result<(), RuntimeError> {
        let stamp = ArtifactStamp::from_metadata(artifact, &disk.metadata()?)
            .map_err(|_| RuntimeError::IdentityMismatch("cold template type or size"))?;
        let verified = self.validated_artifacts.lock().map_err(|_| {
            RuntimeError::IdentityMismatch("cold template verification unavailable")
        })?;
        if verified.get(&artifact.path) != Some(&stamp) {
            return Err(RuntimeError::IdentityMismatch(
                "cold template verification changed",
            ));
        }
        Ok(())
    }

    pub(super) fn validate_artifact_with(
        &self,
        artifact: &TemplateArtifact,
        hash: impl FnOnce(File) -> std::io::Result<String>,
    ) -> NodeResult<()> {
        let stamp = ArtifactStamp::read(artifact)?;
        let cached = self
            .validated_artifacts
            .lock()
            .map_err(|_| "artifact cache lock failed")?
            .get(&artifact.path)
            == Some(&stamp);
        // Neither a full hash nor filesystem I/O runs under the shared cache
        // lock. A concurrent miss may hash twice, within the caller's bounded
        // work allowance; it cannot make another sandbox wait for this hash.
        if !cached && hash(File::open(&artifact.path)?)? != artifact.sha256 {
            return Err("template artifact digest mismatch or changed during verification".into());
        }
        if ArtifactStamp::read(artifact)? != stamp {
            return Err("template artifact digest mismatch or changed during verification".into());
        }
        if !cached {
            self.validated_artifacts
                .lock()
                .map_err(|_| "artifact cache lock failed")?
                .insert(artifact.path.clone(), stamp);
        }
        Ok(())
    }

    pub(super) fn secret_for_vm(
        &self,
        sandbox: core::SandboxId,
        vm: core::VmId,
    ) -> NodeResult<GuestSecret> {
        let context = self.original_source_context(&sandproof_protocol::ResourceRef {
            kind: sandproof_protocol::ResourceKind::Vm,
            id: sandproof_protocol::ResourceId::try_from(self.vm_name(vm))?,
        })?;
        if context.binding.sandbox != sandbox || context.binding.vm != vm {
            return Err("credential VM differs from original sandbox binding".into());
        }
        self.secret(sandbox, context.binding.generation)
    }

    pub(super) fn secret_path(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> PathBuf {
        self.config.state_dir.join("secrets").join(secret_file_name(
            &self.config.namespace,
            sandbox,
            generation,
        ))
    }

    pub(super) fn secret(
        &self,
        sandbox: core::SandboxId,
        generation: core::Generation,
    ) -> NodeResult<GuestSecret> {
        let path = self.secret_path(sandbox, generation);
        check_trusted_path(&path)?;
        let value: GuestSecret = crate::json_file::from_reader(File::open(&path)?)?;
        File::open(path.parent().ok_or("secret parent")?)?.sync_all()?;
        if generation == 0
            || value.generation != generation
            || value.token.len() < 32
            || value.restore_target.as_ref().is_some_and(|restore| {
                restore.generation() != generation || value.workspace.is_some()
            })
            || value.sha512.len() != 128
            || hash_token(&value.token) != value.sha512
            || value
                .template
                .as_ref()
                .is_some_and(|binding| !binding.is_valid())
        {
            return Err("stored guest secret hash mismatch".into());
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_generation_names_are_distinct_and_fit_the_original_entry_bound() {
        assert_eq!(secret_file_name("ns", core::SandboxId(1), 1), "sb-ns-1-1");
        assert_ne!(
            secret_file_name("ns", core::SandboxId(1), 1),
            secret_file_name("ns", core::SandboxId(1), 2)
        );
        let maximum = secret_file_name("0123456789abcdef", core::SandboxId(u64::MAX), u64::MAX);
        assert!(maximum.len() <= 64);
        assert!(sandproof_protocol::ResourceId::try_from(maximum).is_ok());
    }
}

#[cfg(test)]
mod hot_fanout_tests {
    use super::*;
    use sandproof_controller_service::templates::ResourceShape;

    fn descriptor() -> TemplateBinding {
        TemplateBinding {
            template_id: "agent".into(),
            revision: "v1".into(),
            owner: Some(1),
            kernel: TemplateArtifact {
                path: "/protected/vmlinux".into(),
                sha256: "a".repeat(64),
                size_bytes: 4096,
            },
            rootfs: TemplateArtifact {
                path: "/protected/rootfs".into(),
                sha256: "b".repeat(64),
                size_bytes: 1024 * 1024,
            },
            resources: ResourceShape {
                cpu_count: 2,
                memory_mib: 128,
                disk_bytes: 1024 * 1024,
                host_memory_bytes: 256 * 1024 * 1024,
            },
            envd_version: "0.9.0".into(),
            guest: None,
            startup: None,
        }
    }

    fn reallocated_boot() -> (TemplateBinding, HotFanoutTemplate, CreateOptions) {
        let mut registered = descriptor();
        registered.template_id = "workcheckpoint".into();
        registered.revision = MEMCG_STABLE_REVISION.into();
        let (kernel_digest, kernel_bytes) = WorkcheckpointKernel::MemcgStableV1.identity();
        registered.kernel.sha256 = kernel_digest.into();
        registered.kernel.size_bytes = kernel_bytes;
        registered.rootfs.sha256 = MEMCG_STABLE_ROOTFS_SHA256.into();
        registered.rootfs.size_bytes = MEMCG_STABLE_ROOTFS_BYTES;
        registered.resources.disk_bytes = MEMCG_STABLE_ROOTFS_BYTES;
        let pin = HotFanoutTemplate {
            descriptor_digest: registered.canonical_digest().unwrap(),
            checkpoint_id: "workspace-start".into(),
            max_branches: 2,
            checkpoint_bootstrap: true,
            checkpoint_scope: Some("training-workspace".try_into().unwrap()),
        };
        let options = CreateOptions {
            template: Some(TemplateBinding {
                owner: Some(2),
                ..registered.clone()
            }),
            ..CreateOptions::default()
        };
        (registered, pin, options)
    }

    fn create_target(owner: &str) -> InitialWorkspaceTarget {
        InitialWorkspaceTarget {
            create: sandproof_protocol::lifecycle::OperationKey {
                deployment: "deployment".try_into().unwrap(),
                owner: owner.try_into().unwrap(),
                window: 2.try_into().unwrap(),
                sequence: 5.try_into().unwrap(),
            },
            session: "sandbox-2".try_into().unwrap(),
            startup_deadline_ms: std::num::NonZeroU64::new(90_000),
        }
    }

    #[test]
    fn lifecycle_boot_keeps_original_pin_after_local_owner_reallocation() {
        let (registered, pin, mut options) = reallocated_boot();
        let target = |owner: &str| LifecycleLaunchTarget::Create(create_target(owner));
        assert!(approved_deployment_template(Some(&pin), &[], options.template.as_ref()).is_err());

        let accepted = target("1");
        let boot =
            lifecycle_boot_pin(&options, &accepted, core::TenantId(2), Some(&pin), &[]).unwrap();
        let credential = launch_secret(boot, &accepted, 1, &"a".repeat(32), &options).unwrap();
        assert_eq!(credential.template, options.template);
        assert_eq!(credential.template.as_ref().unwrap().owner, Some(2));
        assert_eq!(
            credential.boot_template().unwrap().as_deref(),
            Some(&registered)
        );
        assert_eq!(
            confirm_deployment_boot_pin(&credential, None, std::slice::from_ref(&pin)).unwrap(),
            Some(&pin)
        );
        assert!(confirm_deployment_boot_pin(&credential, None, &[]).is_err());
        assert_eq!(
            workcheckpoint_boot(Some(&pin), credential.boot_template().unwrap().as_deref())
                .unwrap(),
            (true, Some(WorkcheckpointKernel::MemcgStableV1)),
        );

        assert!(
            lifecycle_boot_pin(&options, &target("3"), core::TenantId(2), Some(&pin), &[]).is_err()
        );
        assert!(
            lifecycle_boot_pin(&options, &accepted, core::TenantId(3), Some(&pin), &[]).is_err()
        );

        options.template.as_mut().unwrap().rootfs.path = "/protected/substituted-rootfs".into();
        assert!(
            lifecycle_boot_pin(&options, &accepted, core::TenantId(2), Some(&pin), &[]).is_err()
        );
    }

    #[test]
    fn resume_boot_retains_original_owner_and_snapshot_identity() {
        let (registered, pin, options) = reallocated_boot();
        let original = create_target("1");
        let restore = serde_json::from_value(serde_json::json!({
            "original_workspace": original,
            "generation": 2,
            "work_binding": sandproof_protocol::lifecycle::ContentDigest::from_sha256([7; 32]),
        }))
        .unwrap();
        let target = LifecycleLaunchTarget::Resume(restore);
        let boot =
            lifecycle_boot_pin(&options, &target, core::TenantId(2), Some(&pin), &[]).unwrap();
        let credential = launch_secret(boot, &target, 2, &"b".repeat(32), &options).unwrap();
        assert!(credential.workspace.is_none());
        assert_eq!(credential.template, options.template);
        assert_eq!(
            confirm_deployment_boot_pin(&credential, Some(&pin), &[]).unwrap(),
            Some(&pin)
        );
        let reopened: GuestSecret =
            serde_json::from_slice(&serde_json::to_vec(&credential).unwrap()).unwrap();
        let source_template = reopened.boot_template().unwrap().unwrap();
        assert_eq!(source_template.as_ref(), &registered);
        let cpu = sandproof_protocol::lifecycle::ContentDigest::from_sha256([3; 32]);
        let compatibility = super::super::full_capture::expected_compatibility;
        assert_eq!(
            compatibility(&source_template, [4; 32], [5; 32], cpu).unwrap(),
            compatibility(&registered, [4; 32], [5; 32], cpu).unwrap(),
        );
        assert_ne!(
            compatibility(&source_template, [4; 32], [5; 32], cpu).unwrap(),
            compatibility(options.template.as_ref().unwrap(), [4; 32], [5; 32], cpu).unwrap(),
        );
    }

    #[test]
    #[ignore = "requires root and SANDPROOF_ARTIFACT_TEST_PARENT in a trusted private directory; no KVM or VM"]
    fn reallocated_owner_launch_credential_reopens_under_original_pin() {
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::PermissionsExt;

        assert_eq!(rustix::process::geteuid().as_raw(), 0);
        let parent = std::env::var_os("SANDPROOF_ARTIFACT_TEST_PARENT").unwrap();
        let directory = tempfile::tempdir_in(parent).unwrap();
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let path = directory.path().join("credential");
        let (_, pin, options) = reallocated_boot();
        let target = LifecycleLaunchTarget::Create(create_target("1"));
        let boot =
            lifecycle_boot_pin(&options, &target, core::TenantId(2), Some(&pin), &[]).unwrap();
        let mut credential = launch_secret(boot, &target, 1, &"a".repeat(32), &options).unwrap();
        let digest = Sha256::digest(credential.token.as_bytes()).into();
        fs::write(&path, serde_json::to_vec(&credential).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        let inspect = |options: &CreateOptions, retained: &[HotFanoutTemplate]| {
            launch_observation::credential_status(&path, 1, options, &digest, |stored| {
                confirm_deployment_boot_pin(stored, None, retained).map(|_| ())
            })
        };
        let retained = std::slice::from_ref(&pin);
        assert_eq!(
            inspect(&options, retained).unwrap(),
            LaunchCredentialStatus::Intact
        );
        assert!(inspect(&options, &[]).is_err());
        let mut foreign_local = options.clone();
        foreign_local.template.as_mut().unwrap().owner = Some(3);
        assert!(inspect(&foreign_local, retained).is_err());

        credential.workspace.as_mut().unwrap().create.owner = "3".try_into().unwrap();
        fs::write(&path, serde_json::to_vec(&credential).unwrap()).unwrap();
        assert!(inspect(&options, retained).is_err());
    }

    fn restore_boot_descriptor() -> TemplateBinding {
        let mut template = descriptor();
        template.template_id = MEMCG_WHOLE_ROOT_TEMPLATE.into();
        let (kernel, kernel_bytes) = WorkcheckpointKernel::MemcgStableV1.identity();
        template.kernel.sha256 = kernel.into();
        template.kernel.size_bytes = kernel_bytes;
        template.rootfs.size_bytes = MEMCG_STABLE_ROOTFS_BYTES;
        template.resources.disk_bytes = MEMCG_STABLE_ROOTFS_BYTES;
        template.resources.memory_mib = 2048;
        template.resources.host_memory_bytes = 3072 * 1024 * 1024;
        template.startup = Some(sandproof_controller_service::templates::TemplateStartup {
            env_vars: BTreeMap::default(),
            user: "ubuntu".into(),
            workdir: "/home/ubuntu".into(),
            argv: Vec::new(),
        });
        template
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
    fn ordinary_restore_guest_revisions_keep_distinct_exact_boot_pins() {
        let mut template = restore_boot_descriptor();
        let pin_for = |template: &TemplateBinding| HotFanoutTemplate {
            descriptor_digest: template.canonical_digest().unwrap(),
            checkpoint_id: "trained".into(),
            max_branches: 2,
            checkpoint_bootstrap: true,
            checkpoint_scope: Some("training-whole-root-v1".try_into().unwrap()),
        };
        for (revision, expected, foreign) in [
            (
                MEMCG_SESSION_RESTORE_REVISION,
                MEMCG_SESSION_RESTORE_ROOTFS_SHA256,
                MEMCG_SESSION_RETIRE_SDK_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_RETIRE_SDK_REVISION,
                MEMCG_SESSION_RETIRE_SDK_ROOTFS_SHA256,
                MEMCG_SESSION_RESTORE_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_RETIRE_SDK_REVISION,
                MEMCG_SESSION_RETIRE_SDK_ROOTFS_SHA256,
                MEMCG_SESSION_ACTIVE_SDK_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_ACTIVE_SDK_REVISION,
                MEMCG_SESSION_ACTIVE_SDK_ROOTFS_SHA256,
                MEMCG_SESSION_RETIRE_SDK_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_ACTIVE_SDK_REVISION,
                MEMCG_SESSION_ACTIVE_SDK_ROOTFS_SHA256,
                MEMCG_SESSION_FENCED_RESUME_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_FENCED_RESUME_REVISION,
                MEMCG_SESSION_FENCED_RESUME_ROOTFS_SHA256,
                MEMCG_SESSION_ACTIVE_SDK_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_FENCED_RESUME_REVISION,
                MEMCG_SESSION_FENCED_RESUME_ROOTFS_SHA256,
                MEMCG_SESSION_FENCED_RESUME_V2_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_FENCED_RESUME_V2_REVISION,
                MEMCG_SESSION_FENCED_RESUME_V2_ROOTFS_SHA256,
                MEMCG_SESSION_FENCED_RESUME_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_FENCED_RESUME_V2_REVISION,
                MEMCG_SESSION_FENCED_RESUME_V2_ROOTFS_SHA256,
                MEMCG_SESSION_FENCED_RESUME_V3_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_FENCED_RESUME_V3_REVISION,
                MEMCG_SESSION_FENCED_RESUME_V3_ROOTFS_SHA256,
                MEMCG_SESSION_FENCED_RESUME_V2_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_RETIRE_SDK_REVISION,
                MEMCG_SESSION_RETIRE_SDK_ROOTFS_SHA256,
                MEMCG_SELECTED_LISTENER_ROOTFS_SHA256,
            ),
            (
                MEMCG_SELECTED_LISTENER_REVISION,
                MEMCG_SELECTED_LISTENER_ROOTFS_SHA256,
                MEMCG_SELECTED_LISTENER_V2_ROOTFS_SHA256,
            ),
            (
                MEMCG_SELECTED_LISTENER_V2_REVISION,
                MEMCG_SELECTED_LISTENER_V2_ROOTFS_SHA256,
                MEMCG_SELECTED_LISTENER_ROOTFS_SHA256,
            ),
            (
                MEMCG_SELECTED_LISTENER_V2_REVISION,
                MEMCG_SELECTED_LISTENER_V2_ROOTFS_SHA256,
                "68bb72b8e20031bc51d9030939f6583039b9f95655bcc0e520c6a9c08c0361ad",
            ),
            (
                MEMCG_SELECTED_LISTENER_V2_REVISION,
                MEMCG_SELECTED_LISTENER_V2_ROOTFS_SHA256,
                MEMCG_SESSION_FENCED_RESUME_V3_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_FENCED_RESUME_V3_REVISION,
                MEMCG_SESSION_FENCED_RESUME_V3_ROOTFS_SHA256,
                MEMCG_SELECTED_LISTENER_V2_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_FENCED_RESUME_V3_REVISION,
                MEMCG_SESSION_FENCED_RESUME_V3_ROOTFS_SHA256,
                MEMCG_SESSION_FREEZE_EVIDENCE_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_FREEZE_EVIDENCE_REVISION,
                MEMCG_SESSION_FREEZE_EVIDENCE_ROOTFS_SHA256,
                MEMCG_SESSION_FENCED_RESUME_V3_ROOTFS_SHA256,
            ),
            (
                MEMCG_SESSION_FREEZE_EVIDENCE_REVISION,
                MEMCG_SESSION_FREEZE_EVIDENCE_ROOTFS_SHA256,
                MEMCG_SELECTED_LISTENER_V2_ROOTFS_SHA256,
            ),
            (
                MEMCG_SELECTED_LISTENER_V2_REVISION,
                MEMCG_SELECTED_LISTENER_V2_ROOTFS_SHA256,
                MEMCG_SESSION_FREEZE_EVIDENCE_ROOTFS_SHA256,
            ),
        ] {
            template.revision = revision.into();
            template.rootfs.sha256 = expected.into();
            let pin = pin_for(&template);
            assert_eq!(
                workcheckpoint_boot(Some(&pin), Some(&template)).unwrap(),
                (true, Some(WorkcheckpointKernel::MemcgStableV1))
            );
            assert!(workcheckpoint_boot(None, Some(&template)).is_err());
            let mut wrong = template.clone();
            wrong.rootfs.sha256 = foreign.into();
            assert!(workcheckpoint_boot(Some(&pin_for(&wrong)), Some(&wrong)).is_err());
            wrong = template.clone();
            wrong.startup.as_mut().unwrap().user = "root".into();
            assert!(workcheckpoint_boot(Some(&pin_for(&wrong)), Some(&wrong)).is_err());
            wrong = template.clone();
            wrong.startup.as_mut().unwrap().workdir = "/root".into();
            assert!(workcheckpoint_boot(Some(&pin_for(&wrong)), Some(&wrong)).is_err());
            wrong = template.clone();
            wrong.owner = Some(190);
            assert!(workcheckpoint_boot(Some(&pin), Some(&wrong)).is_err());
        }
    }

    #[test]
    fn pin_checks_exact_local_owner_artifacts_and_revision() {
        let mut template = descriptor();
        let pin = HotFanoutTemplate {
            descriptor_digest: template.canonical_digest().unwrap(),
            checkpoint_id: "trained".into(),
            max_branches: 4,
            checkpoint_bootstrap: false,
            checkpoint_scope: None,
        };
        assert!(
            approved_hot_template(None, Some(&template))
                .unwrap()
                .is_none()
        );
        assert!(approved_hot_template(Some(&pin), None).unwrap().is_none());
        assert_eq!(
            approved_hot_template(Some(&pin), Some(&template)).unwrap(),
            Some(&pin)
        );
        template.owner = Some(2);
        assert!(
            approved_hot_template(Some(&pin), Some(&template))
                .unwrap()
                .is_none()
        );
        template.owner = Some(1);
        template.rootfs.sha256 = "c".repeat(64);
        assert!(
            approved_hot_template(Some(&pin), Some(&template))
                .unwrap()
                .is_none()
        );
        let mut template = descriptor();
        template.revision = "v2".into();
        assert!(
            approved_hot_template(Some(&pin), Some(&template))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn legacy_mmio_requires_the_exact_registered_workcheckpoint_kernel() {
        let mut template = descriptor();
        template.template_id = "workcheckpoint".into();
        template.kernel.sha256 = sandbox_runtime::WORKCHECKPOINT_LEGACY_KERNEL_SHA256.into();
        template.kernel.size_bytes = sandbox_runtime::WORKCHECKPOINT_LEGACY_KERNEL_BYTES;
        let mut pin = HotFanoutTemplate {
            descriptor_digest: template.canonical_digest().unwrap(),
            checkpoint_id: "trained".into(),
            max_branches: 4,
            checkpoint_bootstrap: true,
            checkpoint_scope: Some("workspace".try_into().unwrap()),
        };
        let selected = approved_hot_template(Some(&pin), Some(&template)).unwrap();
        assert_eq!(
            workcheckpoint_boot(selected, Some(&template)).unwrap(),
            (true, None)
        );
        assert_eq!(
            workcheckpoint_boot(None, Some(&template)).unwrap(),
            (false, None)
        );
        let old_pin = HotFanoutTemplate {
            checkpoint_bootstrap: false,
            checkpoint_scope: None,
            ..pin.clone()
        };
        assert_eq!(
            workcheckpoint_boot(Some(&old_pin), Some(&template)).unwrap(),
            (false, None)
        );

        template.kernel.sha256 = "a".repeat(64);
        assert!(approved_hot_template(Some(&pin), Some(&template)).is_err());
        pin.descriptor_digest = template.canonical_digest().unwrap();
        assert!(approved_hot_template(Some(&pin), Some(&template)).is_err());
        template.kernel.sha256 = sandbox_runtime::WORKCHECKPOINT_LEGACY_KERNEL_SHA256.into();
        template.kernel.size_bytes += 1;
        pin.descriptor_digest = template.canonical_digest().unwrap();
        assert!(approved_hot_template(Some(&pin), Some(&template)).is_err());
        template.template_id = "another-product".into();
        pin.descriptor_digest = template.canonical_digest().unwrap();
        let selected = approved_hot_template(Some(&pin), Some(&template)).unwrap();
        assert_eq!(
            workcheckpoint_boot(selected, Some(&template)).unwrap(),
            (false, None)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
    fn persistent_unload_requires_the_original_gate_c_approval_for_hot_parents() {
        let mut gate_c = descriptor();
        gate_c.template_id = MEMCG_WHOLE_ROOT_TEMPLATE.into();
        gate_c.revision = MEMCG_WHOLE_ROOT_GATE_C_REVISION.into();
        let (kernel, bytes) = WorkcheckpointKernel::MemcgStableV1.identity();
        gate_c.kernel.sha256 = kernel.into();
        gate_c.kernel.size_bytes = bytes;
        gate_c.rootfs.sha256 = MEMCG_WHOLE_ROOT_GATE_C_ROOTFS_SHA256.into();
        gate_c.rootfs.size_bytes = MEMCG_STABLE_ROOTFS_BYTES;
        gate_c.resources = ResourceShape {
            cpu_count: 2,
            memory_mib: 2048,
            disk_bytes: MEMCG_STABLE_ROOTFS_BYTES,
            host_memory_bytes: 3072 * 1024 * 1024,
        };
        gate_c.startup = Some(sandproof_controller_service::templates::TemplateStartup {
            env_vars: BTreeMap::default(),
            user: "ubuntu".into(),
            workdir: "/home/ubuntu".into(),
            argv: Vec::new(),
        });
        let pin_for = |template: &TemplateBinding| HotFanoutTemplate {
            descriptor_digest: template.canonical_digest().unwrap(),
            checkpoint_id: "workspace-start".into(),
            max_branches: 2,
            checkpoint_bootstrap: true,
            checkpoint_scope: Some("training-whole-root-v1".try_into().unwrap()),
        };
        let gate_c_pin = pin_for(&gate_c);
        assert!(!check_persistent_unload_parent(Some(&gate_c_pin), &[], None, None).unwrap());
        assert!(
            check_persistent_unload_parent(
                Some(&gate_c_pin),
                &[],
                Some(&gate_c_pin),
                Some(&gate_c)
            )
            .unwrap()
        );

        for (revision, rootfs) in [
            (
                MEMCG_WHOLE_ROOT_GATE_C_V3_REVISION,
                MEMCG_WHOLE_ROOT_GATE_C_V3_ROOTFS_SHA256,
            ),
            (
                MEMCG_WHOLE_ROOT_GATE_C_SELECTED_SAVE_REVISION,
                MEMCG_WHOLE_ROOT_GATE_C_SELECTED_SAVE_ROOTFS_SHA256,
            ),
        ] {
            let mut new_gate_c = gate_c.clone();
            new_gate_c.revision = revision.into();
            let wrong_image = pin_for(&new_gate_c);
            assert!(
                check_persistent_unload_parent(
                    Some(&wrong_image),
                    &[],
                    Some(&wrong_image),
                    Some(&new_gate_c)
                )
                .is_err()
            );
            new_gate_c.rootfs.sha256 = rootfs.into();
            let new_pin = pin_for(&new_gate_c);
            assert!(
                check_persistent_unload_parent(
                    Some(&new_pin),
                    &[],
                    Some(&new_pin),
                    Some(&new_gate_c)
                )
                .unwrap()
            );
            assert!(
                check_persistent_unload_parent(
                    Some(&new_pin),
                    std::slice::from_ref(&gate_c_pin),
                    Some(&gate_c_pin),
                    Some(&gate_c)
                )
                .unwrap()
            );
            assert!(
                check_persistent_unload_parent(
                    Some(&new_pin),
                    &[],
                    Some(&gate_c_pin),
                    Some(&new_gate_c)
                )
                .is_err()
            );
            assert!(
                check_persistent_unload_parent(
                    Some(&new_pin),
                    &[],
                    Some(&gate_c_pin),
                    Some(&gate_c)
                )
                .is_err()
            );
        }

        let mut b_only = gate_c.clone();
        b_only.revision = MEMCG_WHOLE_ROOT_B_ONLY_V7_REVISION.into();
        b_only.rootfs.sha256 = MEMCG_WHOLE_ROOT_B_ONLY_V7_ROOTFS_SHA256.into();
        let b_pin = pin_for(&b_only);
        assert!(approved_hot_template(Some(&b_pin), Some(&b_only)).is_ok());
        assert!(
            check_persistent_unload_parent(
                Some(&b_pin),
                std::slice::from_ref(&gate_c_pin),
                Some(&gate_c_pin),
                Some(&gate_c),
            )
            .unwrap()
        );
        assert!(
            check_persistent_unload_parent(Some(&b_pin), &[], Some(&b_pin), Some(&b_only)).is_err()
        );
        assert!(
            check_persistent_unload_parent(Some(&b_pin), &[], Some(&gate_c_pin), Some(&gate_c))
                .is_err()
        );

        assert!(
            check_persistent_unload_parent(None, &[], Some(&gate_c_pin), Some(&gate_c)).is_err()
        );
        let changed_pin = HotFanoutTemplate {
            checkpoint_id: "another-start".into(),
            ..gate_c_pin.clone()
        };
        assert!(
            check_persistent_unload_parent(
                Some(&changed_pin),
                &[],
                Some(&gate_c_pin),
                Some(&gate_c)
            )
            .is_err()
        );
        assert!(
            check_persistent_unload_parent(Some(&gate_c_pin), &[], Some(&gate_c_pin), None)
                .is_err()
        );
    }

    #[test]
    fn retained_boot_pin_selects_the_exact_original_descriptor() {
        let mut original = descriptor();
        original.template_id = "workcheckpoint".into();
        original.revision = MEMCG_STABLE_REVISION.into();
        let (sha, bytes) = WorkcheckpointKernel::MemcgStableV1.identity();
        original.kernel.sha256 = sha.into();
        original.kernel.size_bytes = bytes;
        original.rootfs.sha256 = MEMCG_STABLE_ROOTFS_SHA256.into();
        original.rootfs.size_bytes = MEMCG_STABLE_ROOTFS_BYTES;
        original.resources = ResourceShape {
            cpu_count: 2,
            memory_mib: 2048,
            disk_bytes: MEMCG_STABLE_ROOTFS_BYTES,
            host_memory_bytes: 3072 * 1024 * 1024,
        };
        let old = HotFanoutTemplate {
            descriptor_digest: original.canonical_digest().unwrap(),
            checkpoint_id: "startup".into(),
            max_branches: 2,
            checkpoint_bootstrap: true,
            checkpoint_scope: Some("training-workspace".try_into().unwrap()),
        };
        let mut next = original.clone();
        next.revision = MEMCG_PREPARE_OBSERVE_REVISION.into();
        next.rootfs.sha256 = MEMCG_PREPARE_OBSERVE_ROOTFS_SHA256.into();
        let new = HotFanoutTemplate {
            descriptor_digest: next.canonical_digest().unwrap(),
            ..old.clone()
        };
        assert_eq!(
            approved_deployment_template(Some(&new), std::slice::from_ref(&old), Some(&original))
                .unwrap(),
            Some(&old)
        );
        assert_eq!(
            approved_deployment_template(Some(&new), std::slice::from_ref(&old), Some(&next))
                .unwrap(),
            Some(&new)
        );
        assert_eq!(
            approved_deployment_template(Some(&old), std::slice::from_ref(&new), Some(&next))
                .unwrap(),
            Some(&new)
        );
        assert!(approved_deployment_template(Some(&old), &[], Some(&next)).is_err());
    }

    #[test]
    fn save_writer_rejects_another_approved_generation_with_the_same_checkpoint_pin() {
        use super::super::branch_control::BranchPinRequirement;

        let whole_root = |revision: &str, rootfs: &str| {
            let mut template = descriptor();
            template.template_id = MEMCG_WHOLE_ROOT_TEMPLATE.into();
            template.revision = revision.into();
            let (kernel, bytes) = WorkcheckpointKernel::MemcgStableV1.identity();
            template.kernel.sha256 = kernel.into();
            template.kernel.size_bytes = bytes;
            template.rootfs.sha256 = rootfs.into();
            template.rootfs.size_bytes = MEMCG_STABLE_ROOTFS_BYTES;
            template.resources = ResourceShape {
                cpu_count: 2,
                memory_mib: 2048,
                disk_bytes: MEMCG_STABLE_ROOTFS_BYTES,
                host_memory_bytes: 3072 * 1024 * 1024,
            };
            template.startup = Some(sandproof_controller_service::templates::TemplateStartup {
                env_vars: BTreeMap::default(),
                user: "ubuntu".into(),
                workdir: "/home/ubuntu".into(),
                argv: Vec::new(),
            });
            template
        };
        let v6 = whole_root(
            MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION,
            MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V6_ROOTFS_SHA256,
        );
        let v7 = whole_root(
            MEMCG_WHOLE_ROOT_B_ONLY_V7_REVISION,
            MEMCG_WHOLE_ROOT_B_ONLY_V7_ROOTFS_SHA256,
        );
        let checkpoint: sandproof_protocol::ResourceId = "workspace-start".try_into().unwrap();
        let protected_pin = |template: &TemplateBinding| HotFanoutTemplate {
            descriptor_digest: template.canonical_digest().unwrap(),
            checkpoint_id: checkpoint.as_str().into(),
            max_branches: 4,
            checkpoint_bootstrap: true,
            checkpoint_scope: Some("training-whole-root-v1".try_into().unwrap()),
        };
        let (birth, retained) = (protected_pin(&v6), protected_pin(&v7));
        let writer = BranchPinRequirement::save(&checkpoint, retained.descriptor_digest);
        for (original_template, expected) in [(&v6, false), (&v7, true)] {
            let original_pin = approved_deployment_template(
                Some(&birth),
                std::slice::from_ref(&retained),
                Some(original_template),
            )
            .unwrap();
            assert_eq!(original_pin.unwrap().checkpoint_id, checkpoint.as_str());
            assert_eq!(
                original_pin.is_some_and(|pin| writer.matches(pin)),
                expected
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "single end-to-end test scenario")]
    fn memcg_legacy_mmio_requires_the_registered_stable_revision_and_assets() {
        let mut template = descriptor();
        template.template_id = "workcheckpoint".into();
        template.revision = MEMCG_STABLE_REVISION.into();
        let kernel = WorkcheckpointKernel::MemcgStableV1;
        let (sha256, bytes) = kernel.identity();
        template.kernel.sha256 = sha256.into();
        template.kernel.size_bytes = bytes;
        template.rootfs.sha256 = MEMCG_STABLE_ROOTFS_SHA256.into();
        template.rootfs.size_bytes = MEMCG_STABLE_ROOTFS_BYTES;
        template.resources = ResourceShape {
            cpu_count: 2,
            memory_mib: 2048,
            disk_bytes: MEMCG_STABLE_ROOTFS_BYTES,
            host_memory_bytes: 3072 * 1024 * 1024,
        };
        let pin_for = |template: &TemplateBinding| HotFanoutTemplate {
            descriptor_digest: template.canonical_digest().unwrap(),
            checkpoint_id: "workspace-start".into(),
            max_branches: 4,
            checkpoint_bootstrap: true,
            checkpoint_scope: Some("training-workspace".try_into().unwrap()),
        };
        let pin = pin_for(&template);
        let selected = approved_hot_template(Some(&pin), Some(&template)).unwrap();
        assert_eq!(
            workcheckpoint_boot(selected, Some(&template)).unwrap(),
            (true, Some(kernel))
        );
        assert!(approved_hot_template(None, Some(&template)).is_err());
        let unprotected = HotFanoutTemplate {
            checkpoint_bootstrap: false,
            checkpoint_scope: None,
            ..pin.clone()
        };
        assert!(approved_hot_template(Some(&unprotected), Some(&template)).is_err());

        let mut changed = template.clone();
        changed.kernel.path = "/other/kernel".into();
        assert!(workcheckpoint_boot(Some(&pin), Some(&changed)).is_err());
        assert!(approved_hot_template(Some(&pin), Some(&changed)).is_err());
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_ok());

        changed = template.clone();
        changed.revision = MEMCG_PREPARE_OBSERVE_REVISION.into();
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed.rootfs.sha256 = MEMCG_PREPARE_OBSERVE_ROOTFS_SHA256.into();
        let diagnostic_pin = pin_for(&changed);
        let diagnostic = approved_hot_template(Some(&diagnostic_pin), Some(&changed)).unwrap();
        assert_eq!(
            workcheckpoint_boot(diagnostic, Some(&changed)).unwrap(),
            (true, Some(kernel))
        );
        assert!(approved_hot_template(Some(&pin), Some(&changed)).is_err());
        changed.revision = MEMCG_STABLE_REVISION.into();
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed.revision = MEMCG_RESTORE_DETAIL_REVISION.into();
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed.rootfs.sha256 = MEMCG_RESTORE_DETAIL_ROOTFS_SHA256.into();
        let detail_pin = pin_for(&changed);
        let detail = approved_hot_template(Some(&detail_pin), Some(&changed)).unwrap();
        assert_eq!(
            workcheckpoint_boot(detail, Some(&changed)).unwrap(),
            (true, Some(kernel))
        );
        assert!(approved_hot_template(Some(&diagnostic_pin), Some(&changed)).is_err());
        changed.revision = MEMCG_PREPARE_OBSERVE_REVISION.into();
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed = template.clone();
        changed.rootfs.sha256 = MEMCG_RESTORE_DETAIL_ROOTFS_SHA256.into();
        changed.revision = MEMCG_WORK_MODE_REVISION.into();
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed.rootfs.sha256 = MEMCG_WORK_MODE_ROOTFS_SHA256.into();
        let work_mode_pin = pin_for(&changed);
        let work_mode = approved_hot_template(Some(&work_mode_pin), Some(&changed)).unwrap();
        assert_eq!(
            workcheckpoint_boot(work_mode, Some(&changed)).unwrap(),
            (true, Some(kernel))
        );
        assert!(approved_hot_template(Some(&detail_pin), Some(&changed)).is_err());
        changed.revision = MEMCG_RESTORE_DETAIL_REVISION.into();
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed = template.clone();
        changed.revision = MEMCG_WHOLE_ROOT_REVISION.into();
        changed.template_id = MEMCG_WHOLE_ROOT_TEMPLATE.into();
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed.rootfs.sha256 = MEMCG_WHOLE_ROOT_ROOTFS_SHA256.into();
        let old_scope = pin_for(&changed);
        assert!(approved_hot_template(Some(&old_scope), Some(&changed)).is_err());
        let precise_scope = HotFanoutTemplate {
            checkpoint_scope: Some("training-whole-root-v1".try_into().unwrap()),
            ..old_scope
        };
        assert!(approved_hot_template(Some(&precise_scope), Some(&changed)).is_ok());
        let prior = changed.clone();
        changed.revision = MEMCG_WHOLE_ROOT_BOOT_REVISION.into();
        let fixed_pin = |descriptor: &TemplateBinding| HotFanoutTemplate {
            descriptor_digest: descriptor.canonical_digest().unwrap(),
            ..precise_scope.clone()
        };
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_err());
        changed.rootfs.sha256 = MEMCG_WHOLE_ROOT_BOOT_ROOTFS_SHA256.into();
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_ok());
        let mut swapped = prior.clone();
        swapped.rootfs.sha256 = changed.rootfs.sha256.clone();
        assert!(approved_hot_template(Some(&fixed_pin(&swapped)), Some(&swapped)).is_err());
        swapped = changed.clone();
        swapped.template_id = "workcheckpoint".into();
        assert!(approved_hot_template(Some(&fixed_pin(&swapped)), Some(&swapped)).is_err());
        changed.revision = MEMCG_WHOLE_ROOT_DEFAULTS_REVISION.into();
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_err());
        changed.startup = Some(sandproof_controller_service::templates::TemplateStartup {
            env_vars: BTreeMap::default(),
            user: "ubuntu".into(),
            workdir: "/home/ubuntu".into(),
            argv: Vec::new(),
        });
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_ok());
        let startup = changed.startup.as_ref().unwrap();
        let payload = crate::startup::init_payload("fixture", &BTreeMap::default(), Some(startup));
        assert_eq!(payload["defaultUser"], "ubuntu");
        assert_eq!(payload["defaultWorkdir"], "/home/ubuntu");
        let mut wrong = changed.clone();
        wrong.startup.as_mut().unwrap().user = "root".into();
        assert!(approved_hot_template(Some(&fixed_pin(&wrong)), Some(&wrong)).is_err());
        wrong.startup = changed.startup.clone();
        wrong.startup.as_mut().unwrap().workdir = "/work".into();
        assert!(approved_hot_template(Some(&fixed_pin(&wrong)), Some(&wrong)).is_err());
        let defaults_v3 = changed.clone();
        changed.revision = MEMCG_WHOLE_ROOT_CAPTURE_DIAG_REVISION.into();
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_err());
        changed.rootfs.sha256 = MEMCG_WHOLE_ROOT_CAPTURE_DIAG_ROOTFS_SHA256.into();
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_ok());
        wrong = defaults_v3;
        wrong.rootfs.sha256.clone_from(&changed.rootfs.sha256);
        assert!(approved_hot_template(Some(&fixed_pin(&wrong)), Some(&wrong)).is_err());
        let diag_v4 = changed.clone();
        changed.revision = MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V5_REVISION.into();
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_err());
        changed.rootfs.sha256 = MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V5_ROOTFS_SHA256.into();
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_ok());
        let mut diag_v4_wrong = diag_v4;
        diag_v4_wrong
            .rootfs
            .sha256
            .clone_from(&changed.rootfs.sha256);
        assert!(
            approved_hot_template(Some(&fixed_pin(&diag_v4_wrong)), Some(&diag_v4_wrong)).is_err()
        );
        let diag_v5 = changed.clone();
        changed.revision = MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION.into();
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_err());
        changed.rootfs.sha256 = MEMCG_WHOLE_ROOT_CAPTURE_DIAG_V6_ROOTFS_SHA256.into();
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_ok());
        let mut diag_v5_wrong = diag_v5;
        diag_v5_wrong
            .rootfs
            .sha256
            .clone_from(&changed.rootfs.sha256);
        assert!(
            approved_hot_template(Some(&fixed_pin(&diag_v5_wrong)), Some(&diag_v5_wrong)).is_err()
        );
        let mut v7 = changed.clone();
        v7.revision = MEMCG_WHOLE_ROOT_B_ONLY_V7_REVISION.into();
        assert!(approved_hot_template(Some(&fixed_pin(&v7)), Some(&v7)).is_err());
        v7.rootfs.sha256 = MEMCG_WHOLE_ROOT_B_ONLY_V7_ROOTFS_SHA256.into();
        assert!(approved_hot_template(Some(&fixed_pin(&v7)), Some(&v7)).is_ok());
        let mut gate_c = v7.clone();
        gate_c.revision = MEMCG_WHOLE_ROOT_GATE_C_REVISION.into();
        assert!(approved_hot_template(Some(&fixed_pin(&gate_c)), Some(&gate_c)).is_err());
        gate_c.rootfs.sha256 = MEMCG_WHOLE_ROOT_GATE_C_ROOTFS_SHA256.into();
        assert!(approved_hot_template(Some(&fixed_pin(&gate_c)), Some(&gate_c)).is_ok());
        gate_c.startup = None;
        assert!(approved_hot_template(Some(&fixed_pin(&gate_c)), Some(&gate_c)).is_err());
        let mut fork4 = v7.clone();
        fork4.revision = MEMCG_WHOLE_ROOT_FORK4_REVISION.into();
        assert!(approved_hot_template(Some(&fixed_pin(&fork4)), Some(&fork4)).is_err());
        fork4.rootfs.sha256 = MEMCG_WHOLE_ROOT_FORK4_ROOTFS_SHA256.into();
        assert!(approved_hot_template(Some(&fixed_pin(&fork4)), Some(&fork4)).is_ok());
        let mut wrong_count_pin = fixed_pin(&fork4);
        wrong_count_pin.max_branches = 5;
        assert!(approved_hot_template(Some(&wrong_count_pin), Some(&fork4)).is_err());
        let mut v7_with_fork4_assets = v7.clone();
        v7_with_fork4_assets
            .rootfs
            .sha256
            .clone_from(&fork4.rootfs.sha256);
        assert!(
            approved_hot_template(
                Some(&fixed_pin(&v7_with_fork4_assets)),
                Some(&v7_with_fork4_assets)
            )
            .is_err()
        );
        assert!(approved_hot_template(Some(&fixed_pin(&v7)), Some(&v7)).is_ok());

        let mut r3 = v7.clone();
        r3.revision = MEMCG_WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION.into();
        assert!(approved_hot_template(Some(&fixed_pin(&r3)), Some(&r3)).is_err());
        r3.rootfs.sha256 = MEMCG_WHOLE_ROOT_A_SAVE_CLEANUP_R3_ROOTFS_SHA256.into();
        assert!(approved_hot_template(Some(&fixed_pin(&r3)), Some(&r3)).is_ok());
        let mut gate_c_with_r3_assets = r3.clone();
        gate_c_with_r3_assets.revision = MEMCG_WHOLE_ROOT_GATE_C_REVISION.into();
        assert!(
            approved_hot_template(
                Some(&fixed_pin(&gate_c_with_r3_assets)),
                Some(&gate_c_with_r3_assets)
            )
            .is_err()
        );
        let mut v7_with_r3_assets = v7.clone();
        v7_with_r3_assets
            .rootfs
            .sha256
            .clone_from(&r3.rootfs.sha256);
        assert!(
            approved_hot_template(
                Some(&fixed_pin(&v7_with_r3_assets)),
                Some(&v7_with_r3_assets)
            )
            .is_err()
        );
        for revision in [
            MEMCG_REPEAT_RESTORE_REVISION,
            MEMCG_REPEAT_KEEP_TWO_REVISION,
        ] {
            let mut repeated = v7.clone();
            repeated.revision = revision.into();
            // Neither revision inherits the published v7 rootfs or the
            // other trial's pin. The acceptance binary may enable one.
            assert!(approved_hot_template(Some(&fixed_pin(&repeated)), Some(&repeated)).is_err());
            if let Some(rootfs) = memcg_rootfs(revision) {
                repeated.rootfs.sha256 = rootfs.into();
                assert!(
                    approved_hot_template(Some(&fixed_pin(&repeated)), Some(&repeated)).is_ok()
                );
                assert!(approved_hot_template(Some(&pin_for(&repeated)), Some(&repeated)).is_err());
            }
        }
        let mut mismatched_v6_rootfs = changed.clone();
        mismatched_v6_rootfs
            .rootfs
            .sha256
            .clone_from(&v7.rootfs.sha256);
        assert!(
            approved_hot_template(
                Some(&fixed_pin(&mismatched_v6_rootfs)),
                Some(&mismatched_v6_rootfs)
            )
            .is_err()
        );
        changed.startup = None;
        assert!(approved_hot_template(Some(&fixed_pin(&changed)), Some(&changed)).is_err());
        changed = prior;
        for scope in ["whole-root", "whole-root-v1"] {
            let alias = HotFanoutTemplate {
                checkpoint_scope: Some(scope.try_into().unwrap()),
                ..precise_scope.clone()
            };
            assert!(approved_hot_template(Some(&alias), Some(&changed)).is_err());
        }
        changed = template.clone();
        changed.revision = "memcg-stable-v2".into();
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed = template.clone();
        changed.kernel.size_bytes += 1;
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed.kernel.size_bytes = bytes;
        changed.kernel.sha256 = "a".repeat(64);
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed.kernel.sha256 = sandbox_runtime::WORKCHECKPOINT_LEGACY_KERNEL_SHA256.into();
        changed.kernel.size_bytes = sandbox_runtime::WORKCHECKPOINT_LEGACY_KERNEL_BYTES;
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed = template.clone();
        changed.rootfs.sha256 = "b".repeat(64);
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
        changed.rootfs.sha256 = template.rootfs.sha256;
        changed.rootfs.size_bytes += 1;
        changed.resources.disk_bytes = changed.rootfs.size_bytes;
        assert!(approved_hot_template(Some(&pin_for(&changed)), Some(&changed)).is_err());
    }

    #[test]
    fn narrower_guest_and_checkpoint_limits_do_not_accept_unprepared_modes() {
        let mut template = descriptor();
        template.envd_version = "0.9.1".into();
        let pin = HotFanoutTemplate {
            descriptor_digest: template.canonical_digest().unwrap(),
            checkpoint_id: "trained".into(),
            max_branches: 4,
            checkpoint_bootstrap: false,
            checkpoint_scope: None,
        };
        assert!(approved_hot_template(Some(&pin), Some(&template)).is_err());
        for (checkpoint, count) in [("", 4), ("a/b", 4), ("trained", 0), ("trained", 65)] {
            let pin = HotFanoutTemplate {
                checkpoint_id: checkpoint.into(),
                max_branches: count,
                ..pin.clone()
            };
            assert!(!pin.is_valid());
        }
    }
}

#[cfg(test)]
#[path = "credentials_restore_tests.rs"]
mod restore_tests;
