; The dedicated catch frame has a single call site. The C personality
; installs its cleanup pad after the search selected this frame.
target triple = "x86_64-unknown-linux-gnu"
declare i32 @lust_static_personality(...)
declare ptr @lust_static_take(ptr)
define i32 @lust_unw_cxx_try(ptr %call, ptr %arg, ptr %caught) noinline personality ptr @lust_static_personality {
entry:
  invoke void %call(ptr %arg) to label %ok unwind label %catch
ok:
  ret i32 0
catch:
  %pair = landingpad { ptr, i32 } cleanup
  %exception = extractvalue { ptr, i32 } %pair, 0
  %payload = call ptr @lust_static_take(ptr %exception)
  store ptr %payload, ptr %caught
  ret i32 1
}
