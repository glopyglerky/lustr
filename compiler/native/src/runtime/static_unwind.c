// x86_64 Linux GNU static libraries use the platform's two-phase unwinder.
// Only the dedicated catch frame claims our exception. All intervening
// cleanup pads continue to use the C personality and the original ladders.
#include <unwind.h>
#include <stdlib.h>
#include <stdint.h>

struct lust_static_exception {
    struct _Unwind_Exception header;
    void *payload;
};

#define LUST_EXCEPTION_CLASS UINT64_C(0x4c555354504e4300)
extern _Unwind_Reason_Code __gcc_personality_v0(int, _Unwind_Action,
    _Unwind_Exception_Class, struct _Unwind_Exception *, struct _Unwind_Context *);

static void lust_static_delete(_Unwind_Reason_Code reason, struct _Unwind_Exception *ex) {
    (void)reason;
    free(ex);
}

__attribute__((noreturn)) void lust_unw_cxx_throw(void *payload) {
    struct lust_static_exception *ex = calloc(1, sizeof *ex);
    if (!ex) abort();
    ex->header.exception_class = LUST_EXCEPTION_CLASS;
    ex->header.exception_cleanup = lust_static_delete;
    ex->payload = payload;
    _Unwind_RaiseException(&ex->header);
    abort();
}

_Unwind_Reason_Code lust_static_personality(int version, _Unwind_Action actions,
    _Unwind_Exception_Class kind, struct _Unwind_Exception *ex, struct _Unwind_Context *ctx) {
    if (version != 1 || kind != LUST_EXCEPTION_CLASS ||
        ex->exception_cleanup != lust_static_delete || (actions & _UA_FORCE_UNWIND))
        return _URC_CONTINUE_UNWIND;
    if (actions & _UA_SEARCH_PHASE) return _URC_HANDLER_FOUND;
    if (!(actions & _UA_HANDLER_FRAME)) return _URC_CONTINUE_UNWIND;
    return __gcc_personality_v0(version, actions, kind, ex, ctx);
}

void *lust_static_take(struct _Unwind_Exception *ex) {
    if (ex->exception_class != LUST_EXCEPTION_CLASS || ex->exception_cleanup != lust_static_delete) abort();
    void *payload = ((struct lust_static_exception *)ex)->payload;
    _Unwind_DeleteException(ex);
    return payload;
}
