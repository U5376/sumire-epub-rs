//! 安卓智能导入的秒开路径：查系统媒体索引（MediaStore），不做目录遍历。
//!
//! iReader 这类阅读器「打开就列出一堆书」不是因为扫盘扫得快，而是它们查的是
//! `ContentResolver`：系统的 MediaProvider 早就把外置存储的文件建好了索引
//! （路径、大小、修改时间、mime），一次 `query` 就把全部 EPUB 端上来，
//! 代价是一次 binder 调用，完全不碰目录树。
//!
//! 索引有权限门槛：没授予「所有文件访问」/ 读存储时，查询只能看到本应用自己的文件。
//! 这时返回 `None`（或空表），由调用方退回白名单目录的限量扫描。

use std::collections::HashSet;
use std::path::PathBuf;

use jni::objects::{JObject, JObjectArray, JString, JValue};
use jni::sys::jobject;
use jni::vm::JavaVM;
use jni::{jni_sig, jni_str};

use super::Found;

/// 外置存储的「所有文件」表（`content://media/external/file`）。
const FILES_SCOPE: &str = "external";
/// 只取三列：路径、字节数、修改时间（秒）。
const PROJECTION: [&str; 3] = ["_data", "_size", "date_modified"];
/// 选择条件：路径以 .epub 结尾，或者 mime 就是 epub。
/// 不能只按 mime 过滤：刚拷进手机、媒体扫描还没跑完的书 mime 会退成
/// `application/octet-stream`，只按 mime 查会漏掉它们。
const SELECTION: &str = "(_data LIKE ? OR mime_type = ?)";
const ARGS: [&str; 2] = ["%.epub", "application/epub+zip"];

fn build_string_array<'l>(
    env: &mut jni::Env<'l>,
    items: &[&str],
) -> jni::errors::Result<JObjectArray<'l>> {
    let cls = env.find_class(jni_str!("java/lang/String"))?;
    let arr = env.new_object_array(items.len() as i32, &cls, JObject::null())?;
    for (i, s) in items.iter().enumerate() {
        let item = env.new_string(*s)?;
        arr.set_element(env, i, &item)?;
    }
    Ok(arr)
}

/// 一次查询返回索引里的全部 EPUB。失败（没 JNI 环境 / 没权限 / provider 报错）返回 `None`。
pub fn epub_files() -> Option<Vec<Found>> {
    // 没有存储权限就别进 MediaStore：旧安卓（Android 7 等）没读权限时 query 直接抛
    // SecurityException，走 JNI 出错路径既拿不到数据又平添风险，直接退回目录扫描。
    if !crate::platform::perm::has_storage_permission() {
        crate::debug_log("media: skip (no storage permission)");
        return None;
    }
    crate::debug_log("media: attach begin");
    let ctx = ndk_context::android_context();
    // SAFETY: 这两个指针由 android-activity 在 NativeActivity 启动时写进 ndk-context，
    // Activity 活着期间一直有效；我们只借用，不负责释放。
    let mut vm_slot = ctx.vm() as jni::sys::JavaVM;
    let vm = unsafe { JavaVM::from_raw(&mut vm_slot) };
    vm.attach_current_thread(|env| -> jni::errors::Result<Option<Vec<Found>>> {
        let context = unsafe { JObject::from_raw(env, ctx.context() as jobject) };

        let resolver = env
            .call_method(
                &context,
                jni_str!("getContentResolver"),
                jni_sig!("()Landroid/content/ContentResolver;"),
                &[],
            )?
            .l()?;

        let files_cls = env.find_class(jni_str!("android/provider/MediaStore$Files"))?;
        let scope = env.new_string(FILES_SCOPE)?;
        let uri = env
            .call_static_method(
                &files_cls,
                jni_str!("getContentUri"),
                jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                &[JValue::Object(&scope)],
            )?
            .l()?;

        let proj = build_string_array(env, &PROJECTION)?;
        let args = build_string_array(env, &ARGS)?;
        let sel = env.new_string(SELECTION)?;
        let null = JObject::null();

        let cursor = env
            .call_method(
                &resolver,
                jni_str!("query"),
                jni_sig!("(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;"),
                &[
                    JValue::Object(&uri),
                    JValue::Object(&proj),
                    JValue::Object(&sel),
                    JValue::Object(&args),
                    JValue::Object(&null),
                ],
            )?
            .l()?;
        if cursor.is_null() {
            crate::debug_log("media: query returned null cursor");
            return Ok(None);
        }
        crate::debug_log("media: query ok");

        let count = env
            .call_method(&cursor, jni_str!("getCount"), jni_sig!("()I"), &[])?
            .i()?;
        crate::debug_log(&format!("media: count={count}"));
        let mut out: Vec<Found> = Vec::new();
        let mut seen: HashSet<PathBuf> = HashSet::new();
        for _ in 0..count {
            // 单行读失败只跳过这一行：一个坏条目不该把整张列表扔掉。
            let moved = env
                .call_method(&cursor, jni_str!("moveToNext"), jni_sig!("()Z"), &[])?
                .z()?;
            if !moved {
                break;
            }
            let raw = env
                .call_method(
                    &cursor,
                    jni_str!("getString"),
                    jni_sig!("(I)Ljava/lang/String;"),
                    &[JValue::Int(0)],
                )?
                .l()?;
            if raw.is_null() {
                continue;
            }
            // 必须手动删掉这一行的局部引用：getString 每行都会新建一个 JString local ref，
            // ART 单个 JNI 局部引用帧上限是 512 个，书多的手机（几百本 EPUB）循环到一半
            // 就会 "local reference table overflow (max=512)" 直接闪退（Android 7 实机 569 本复现）。
            let path = match unsafe { JString::from_raw(env, raw.as_raw()) }.try_to_string(env) {
                Ok(s) => PathBuf::from(s),
                Err(_) => {
                    env.delete_local_ref(raw);
                    continue;
                }
            };
            env.delete_local_ref(raw);
            if !seen.insert(path.clone()) {
                continue;
            }
            // 索引里的条目可能已经被删掉（用户拔了卡 / 删了文件还没触发扫描），
            // 顺手 stat 一次挡掉；EPUB 通常只有几十本，这点开销远小于遍历目录。
            let (size, mtime) = super::meta_of(&path);
            if size == 0 && mtime == 0 {
                continue;
            }
            let col = |env: &mut jni::Env, idx: i32| -> u64 {
                env.call_method(
                    &cursor,
                    jni_str!("getLong"),
                    jni_sig!("(I)J"),
                    &[JValue::Int(idx)],
                )
                .ok()
                .and_then(|v| v.j().ok())
                .unwrap_or(0)
                .max(0) as u64
            };
            let from = path
                .parent()
                .map(|d| d.to_path_buf())
                .unwrap_or_else(|| path.clone());
            out.push(Found {
                path,
                from,
                size: if size > 0 { size } else { col(env, 1) },
                mtime: if mtime > 0 { mtime } else { col(env, 2) },
            });
        }
        let _ = env.call_method(&cursor, jni_str!("close"), jni_sig!("()V"), &[]);
        crate::debug_log(&format!("media: done out={}", out.len()));
        Ok(Some(out))
    })
    .ok()
    .flatten()
}