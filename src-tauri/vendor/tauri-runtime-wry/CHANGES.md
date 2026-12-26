# Changes to tauri-runtime-wry 2.10.0

This folder is the crate `tauri-runtime-wry` 2.10.0 as published on crates.io, with one correction in
`src/lib.rs`: the field `Context::main_thread` is now an `Arc<DispatcherMainThreadContext<T>>`.

**Why:** every copy of an `AppHandle`, `Webview` or `WebviewWindow` copies this context, on any thread.
The context holds tao's `EventLoopWindowTarget`, which has a plain `Rc` inside on Linux and on Windows.
Two threads that copy or drop it at the same moment lose a count. After enough lost counts the memory is
freed while it is still in use, and the app ends with `malloc(): unaligned tcache chunk detected`,
`corrupted double-linked list` or an illegal instruction.

**Guard:** `scripts/window-handle-contract.test.ts` fails if the build stops using this folder or the correction is lost.

**Remove this folder** when Tauri is updated to a version without this fault. Check that
`Context::main_thread` no longer owns an `EventLoopWindowTarget` directly.
