//! Android 存储权限：启动后自动弹窗申请「所有文件访问」（Android 11+）或读存储权限，
//! 没有它导入书籍只能看到本应用自己的文件，公共目录 `/storage/emulated/0/sumire-epub-rs`
//! 也建不出来。
//!
//! 仓库里没有 Java 源码（NativeActivity + 纯 Rust），所以走 JNI 直接调 Activity：
//! 检查权限 → 缺失则 startActivity 跳到系统的授权页（`Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION`）。
//! 调用方式和 `src/importer/media.rs` 里的 MediaStore 查询一致。

use jni::objects::{JObject, JObjectArray, JString, JValue};
use jni::sys::jobject;
use jni::vm::JavaVM;
use jni::{jni_sig, jni_str};

/// `Activity.requestPermissions` 的 requestCode（结果由系统回调，Rust 侧不处理）。
const REQ_READ_STORAGE: i32 = 1001;
/// `Intent.FLAG_ACTIVITY_NEW_TASK`：非 Activity 的 Context 起 Activity 必须带。
const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;
/// `PackageManager.PERMISSION_GRANTED`。
const PERMISSION_GRANTED: i32 = 0;

/// 在已附加的当前线程上跑一段 JNI；拿不到 JVM / 没 JNI 环境时返回 `None`。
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
                // 挂起的 Java 异常会污染后续 JNI 调用，出错时顺手清掉。
                if env.exception_check() {
                    env.exception_clear();
                }
                Err(e)
            }
        }
    })
    .ok()
}

fn sdk_int(env: &mut jni::Env) -> jni::errors::Result<i32> {
    let cls = env.find_class(jni_str!("android/os/Build$VERSION"))?;
    Ok(env
        .get_static_field(&cls, jni_str!("SDK_INT"), jni_sig!("I"))?
        .i()?)
}

/// 是否已能读写公共存储（`/storage/emulated/0` 下的用户文件）。
///
/// - Android 11+：看「所有文件访问」开关（`Environment.isExternalStorageManager()`）；
/// - Android 6~10：看 `READ_EXTERNAL_STORAGE` 运行时权限；
/// - Android 6 以下：安装即授予。
pub fn has_storage_permission() -> bool {
    with_env(|env, context| {
        let sdk = sdk_int(env)?;
        if sdk >= 30 {
            let cls = env.find_class(jni_str!("android/os/Environment"))?;
            Ok(env
                .call_static_method(
                    &cls,
                    jni_str!("isExternalStorageManager"),
                    jni_sig!("()Z"),
                    &[],
                )?
                .z()?)
        } else if sdk >= 23 {
            let perm = env.new_string("android.permission.READ_EXTERNAL_STORAGE")?;
            let r = env.call_method(
                context,
                jni_str!("checkSelfPermission"),
                jni_sig!("(Ljava/lang/String;)I"),
                &[JValue::Object(&perm)],
            )?;
            Ok(r.i()? == PERMISSION_GRANTED)
        } else {
            Ok(true)
        }
    })
    .unwrap_or(false)
}

/// 弹出系统授权界面。返回是否真的把界面拉起来了（拿不到 JNI 环境 / 系统不支持时返回 `false`）。
pub fn request_storage_permission() -> bool {
    let ok = with_env(|env, context| {
        let sdk = sdk_int(env)?;
        crate::debug_log(&format!("request_storage_permission sdk={sdk}"));
        if sdk >= 30 {
            // 优先跳到本应用的「所有文件访问」授权页；个别 ROM 没这一页（抛异常）再退到总列表。
            if start_manage_all_files(env, context, true)? {
                return Ok(true);
            }
            return start_manage_all_files(env, context, false);
        }
        if sdk >= 23 {
            let read = env.new_string("android.permission.READ_EXTERNAL_STORAGE")?;
            let write = env.new_string("android.permission.WRITE_EXTERNAL_STORAGE")?;
            let cls = env.find_class(jni_str!("java/lang/String"))?;
            let arr: JObjectArray = env.new_object_array(2, &cls, JObject::null())?;
            arr.set_element(env, 0, &read)?;
            arr.set_element(env, 1, &write)?;
            let r = env.call_method(
                context,
                jni_str!("requestPermissions"),
                jni_sig!("([Ljava/lang/String;I)V"),
                &[JValue::Object(&arr), JValue::Int(REQ_READ_STORAGE)],
            );
            match r {
                Ok(_) => return Ok(true),
                Err(e) => {
                    // 运行时授权框拉不起来（ROM 限制 / 异常）：退回本应用详情页让用户手动开存储权限。
                    crate::debug_log(&format!("requestPermissions failed: {e}, open app details"));
                    if env.exception_check() {
                        env.exception_clear();
                    }
                    return start_settings_page(
                        env,
                        context,
                        "android.settings.APPLICATION_DETAILS_SETTINGS",
                        true,
                    );
                }
            }
        }
        Ok(false)
    })
    .unwrap_or(false);
    crate::debug_log(&format!("request_storage_permission -> {ok}"));
    ok
}

/// 起系统设置里的「所有文件访问」页。`app_scoped` 为真时带 `package:<包名>` 直接定位到本应用。
/// 起不来（ActivityNotFoundException / SecurityException）时吃掉异常并返回 `Ok(false)`。
fn start_manage_all_files(
    env: &mut jni::Env,
    context: &JObject,
    app_scoped: bool,
) -> jni::errors::Result<bool> {
    let action = if app_scoped {
        "android.settings.MANAGE_APP_ALL_FILES_ACCESS_PERMISSION"
    } else {
        "android.settings.MANAGE_ALL_FILES_ACCESS_PERMISSION"
    };
    start_settings_page(env, context, action, app_scoped)
}

/// 拉起一个系统设置页；`app_scoped` 时附带 `package:<包名>` 的 data 定位到本应用。
fn start_settings_page(
    env: &mut jni::Env,
    context: &JObject,
    action: &str,
    app_scoped: bool,
) -> jni::errors::Result<bool> {
    let intent_cls = env.find_class(jni_str!("android/content/Intent"))?;
    let action_s = env.new_string(action)?;
    let intent = env.new_object(
        &intent_cls,
        jni_sig!("(Ljava/lang/String;)V"),
        &[JValue::Object(&action_s)],
    )?;

    if app_scoped {
        let pkg = env
            .call_method(
                context,
                jni_str!("getPackageName"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        let pkg_name = if pkg.is_null() {
            String::new()
        } else {
            let js = unsafe { JString::from_raw(env, pkg.as_raw()) };
            js.try_to_string(env).unwrap_or_default()
        };
        if !pkg_name.is_empty() {
            let uri_s = env.new_string(format!("package:{pkg_name}"))?;
            let uri_cls = env.find_class(jni_str!("android/net/Uri"))?;
            let uri = env
                .call_static_method(
                    &uri_cls,
                    jni_str!("parse"),
                    jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                    &[JValue::Object(&uri_s)],
                )?
                .l()?;
            env.call_method(
                &intent,
                jni_str!("setData"),
                jni_sig!("(Landroid/net/Uri;)Landroid/content/Intent;"),
                &[JValue::Object(&uri)],
            )?;
        }
    }
    env.call_method(
        &intent,
        jni_str!("addFlags"),
        jni_sig!("(I)Landroid/content/Intent;"),
        &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
    )?;

    let r = env.call_method(
        context,
        jni_str!("startActivity"),
        jni_sig!("(Landroid/content/Intent;)V"),
        &[JValue::Object(&intent)],
    );
    match r {
        Ok(_) => Ok(true),
        Err(_) => {
            // 挂起的 Java 异常会污染后续 JNI 调用，必须清掉。
            if env.exception_check() {
                env.exception_clear();
            }
            Ok(false)
        }
    }
}