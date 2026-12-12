def authorize(call, context):
    if context.centrally_prohibited:
        return deny("managed prohibition")
    if not context.authorized:
        return deny("authority intersection")
    if context.approval_required:
        return require_approval("independent production approval")
    return allow()
