//! Android 系统剪贴板（JNI）。
//!
//! egui-winit 的剪贴板在桌面走 arboard，但在 Android 上只是一个「应用内兜底字符串」：
//! `ctx.copy_text` 到不了系统剪贴板，别的应用复制的文字也读不进来。
//! 所以搜索框长按菜单里的「复制 / 剪切 / 粘贴」要直接调系统的 `ClipboardManager`。
//!
//! 仓库里没有 Java 源码，调用方式与 `src/platform/perm.rs` / `src/importer/media.rs` 一致：
//! 从 ndk-context 拿 Activity 的 JNI 上下文，attach 当前线程后调 Java 方法。

use jni::objects::{JObject, JString, JValue};
use jni::sys::jobject;
use jni::vm::JavaVM;
use jni::{jni_sig, jni_str};

/// 在已附加的当前线程上跑一段 JNI；失败时把挂起的 Java 异常清掉，避免污染后续调用。
fn with_env<R>(f: impl FnOnce(&mut jni::Env, &JObject) -> jni::errors::Result<R>) -> Option<R> {
    let ctx = ndk_context::android_context();
    // SAFETY: 这两个指针由 android-activity 在 NativeActivity 启动时写进 ndk-context，
    // Activity 活着期间一直有效；我们只借用，不负责释放。
    let mut vm_slot = ctx.vm() as jni::sys::JavaVM;
    let vm = unsafe { JavaVM::from_raw(&mut vm_slot) };
    vm.attach_current_thread(|env| -> jni::errors::Result<R> {
        let context = unsafe { JObject::from_raw(env, ctx.context() as jobject) };
        match f(env, &context) {
            Ok(v) => Ok(v),
            Err(e) => {
                if env.exception_check() {
                    env.exception_clear();
                }
                Err(e)
            }
        }
    })
    .ok()
}

/// 取系统剪贴板服务（`Context.getSystemService(Context.CLIPBOARD_SERVICE)`）。
fn clipboard_manager<'l>(
    env: &mut jni::Env<'l>,
    context: &JObject,
) -> jni::errors::Result<JObject<'l>> {
    let name = env.new_string("clipboard")?;
    let cm = env
        .call_method(
            context,
            jni_str!("getSystemService"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
            &[JValue::Object(&name)],
        )?
        .l()?;
    Ok(cm)
}

/// 把文字写进系统剪贴板（别的应用也能粘贴）。成功返回 `true`。
pub fn set_text(text: &str) -> bool {
    let text = text.to_string();
    with_env(|env, context| -> jni::errors::Result<bool> {
        let cm = clipboard_manager(env, context)?;
        if cm.is_null() {
            return Ok(false);
        }
        let cls = env.find_class(jni_str!("android/content/ClipData"))?;
        let label = env.new_string("sumire")?;
        let value = env.new_string(&text)?;
        let clip = env
            .call_static_method(
                &cls,
                jni_str!("newPlainText"),
                jni_sig!("(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;"),
                &[JValue::Object(&label), JValue::Object(&value)],
            )?
            .l()?;
        if clip.is_null() {
            return Ok(false);
        }
        env.call_method(
            &cm,
            jni_str!("setPrimaryClip"),
            jni_sig!("(Landroid/content/ClipData;)V"),
            &[JValue::Object(&clip)],
        )?;
        Ok(true)
    })
    .unwrap_or(false)
}

/// 读系统剪贴板里的文字；剪贴板为空 / 只有图片等非文本内容时返回 `None`。
pub fn get_text() -> Option<String> {
    with_env(|env, context| -> jni::errors::Result<Option<String>> {
        let cm = clipboard_manager(env, context)?;
        if cm.is_null() {
            return Ok(None);
        }
        let clip = env
            .call_method(
                &cm,
                jni_str!("getPrimaryClip"),
                jni_sig!("()Landroid/content/ClipData;"),
                &[],
            )?
            .l()?;
        if clip.is_null() {
            return Ok(None);
        }
        let count = env
            .call_method(&clip, jni_str!("getItemCount"), jni_sig!("()I"), &[])?
            .i()?;
        if count <= 0 {
            return Ok(None);
        }
        let item = env
            .call_method(
                &clip,
                jni_str!("getItemAt"),
                jni_sig!("(I)Landroid/content/ClipData$Item;"),
                &[JValue::Int(0)],
            )?
            .l()?;
        if item.is_null() {
            return Ok(None);
        }
        // coerceToText 会顺着 ContentResolver 把 URI 类型的内容也解析成文本，比 getText 更全。
        let cs = env
            .call_method(
                &item,
                jni_str!("coerceToText"),
                jni_sig!("(Landroid/content/Context;)Ljava/lang/CharSequence;"),
                &[JValue::Object(context)],
            )?
            .l()?;
        if cs.is_null() {
            return Ok(None);
        }
        let s = env
            .call_method(&cs, jni_str!("toString"), jni_sig!("()Ljava/lang/String;"), &[])?
            .l()?;
        if s.is_null() {
            return Ok(None);
        }
        let js = unsafe { JString::from_raw(env, s.as_raw()) };
        Ok(js.try_to_string(env).ok())
    })
    .flatten()
}