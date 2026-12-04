"""Select only a second branch Restore in the isolated qualification donor."""
from .checkpoint import Plan
from .linux import WHOLE_ROOT_SCOPE


def second_branch_prepare(request):
    plan = request.get('plan')
    if not isinstance(plan, dict):
        return False
    plan = Plan.parse(plan)
    return (plan.kind == 'prepare' and plan.scope == WHOLE_ROOT_SCOPE
            and plan.target.kind == 'branch' and plan.target.generation == 3)


def install_boot_hook():
    # This module and the original KeepSource witness are added only to the
    # separately sealed qualification archive. Stock images never import them.
    from . import prepared, qualification_restore_fault

    configure = prepared._configure_restore

    def configure_trial(restore, *args, **kwargs):
        configure(restore, *args, **kwargs)
        original = restore.dispatch
        qualification_restore_fault.install(restore)
        witness = restore.dispatch

        def dispatch(request):
            return (witness if isinstance(request, dict) and second_branch_prepare(request)
                    else original)(request)

        restore.dispatch = dispatch

    prepared._configure_restore = configure_trial
