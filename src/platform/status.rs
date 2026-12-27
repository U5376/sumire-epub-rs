//! Android 阅读页页脚要用的状态信息：当前时间（HH:MM）与电量百分比。
//!
//! 桌面实现走 Win32 API（见 `ui.rs` 里的 `clock_text` / `battery_text`）；
//! 安卓上 Rust 标准库拿不到本地时间，也没有类似 API，只能走 JNI 调 Java：
//! - 时间：`java.util.Calendar.getInstance()` 取 HOUR_OF_DAY / MINUTE；
//! - 电量：`context.registerReceiver(null, new IntentFilter(ACTION_BATTERY_CHANGED))`
//!   读 sticky 广播里的 level / scale。
//!
//! 页脚每帧都会来取这两个值，逐帧 JNI 调用开销不小，所以结果在这里缓存 10 秒；
//! 缓存未过期时只是一次加锁 + 克隆短字符串。

use jni::objects::{JObject, JValue};
use jni::sys::jobject;
use jni::vm::JavaVM;
use jni::{jni_sig, jni_str};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 状态信息的刷新间隔：分钟级时间 + 电量，10 秒足够新，也不怕每帧都调 JNI。
const REFRESH: Duration = Duration::from_secs(10);

struct Cached {
    at: Instant,
    clock: String,
    battery: Option<String>,
}

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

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

/// 取本地时间格式化成 `HH:MM`。
fn read_clock(env: &mut jni::Env) -> jni::errors::Result<String> {
    let cls = env.find_class(jni_str!("java/util/Calendar"))?;
    let cal = env
        .call_static_method(
            &cls,
            jni_str!("getInstance"),
            jni_sig!("()Ljava/util/Calendar;"),
            &[],
        )?
        .l()?;
    if cal.is_null() {
        return Ok(String::new());
    }
    // Calendar.HOUR_OF_DAY = 11, Calendar.MINUTE = 12
    let hour = env
        .call_method(&cal, jni_str!("get"), jni_sig!("(I)I"), &[JValue::Int(11)])?
        .i()?;
    let minute = env
        .call_method(&cal, jni_str!("get"), jni_sig!("(I)I"), &[JValue::Int(12)])?
        .i()?;
    Ok(format!("{:02}:{:02}", hour.max(0), minute.max(0)))
}

/// 读 sticky 电量广播里的 level / scale，换算成 `NN%`；拿不到时返回 `None`。
fn read_battery(env: &mut jni::Env, context: &JObject) -> jni::errors::Result<Option<String>> {
    let filter_cls = env.find_class(jni_str!("android/content/IntentFilter"))?;
    let action = env.new_string("android.intent.action.BATTERY_CHANGED")?;
    let filter = env.new_object(
        &filter_cls,
        jni_sig!("(Ljava/lang/String;)V"),
        &[JValue::Object(&action)],
    )?;
    let null = JObject::null();
    let intent = env
        .call_method(
            context,
            jni_str!("registerReceiver"),
            jni_sig!(
                "(Landroid/content/BroadcastReceiver;Landroid/content/IntentFilter;)Landroid/content/Intent;"
            ),
            &[JValue::Object(&null), JValue::Object(&filter)],
        )?
        .l()?;
    if intent.is_null() {
        return Ok(None);
    }
    let k_level = env.new_string("level")?;
    let k_scale = env.new_string("scale")?;
    let level = env
        .call_method(
            &intent,
            jni_str!("getIntExtra"),
            jni_sig!("(Ljava/lang/String;I)I"),
            &[JValue::Object(&k_level), JValue::Int(-1)],
        )?
        .i()?;
    let scale = env
        .call_method(
            &intent,
            jni_str!("getIntExtra"),
            jni_sig!("(Ljava/lang/String;I)I"),
            &[JValue::Object(&k_scale), JValue::Int(-1)],
        )?
        .i()?;
    if level < 0 || scale <= 0 {
        return Ok(None);
    }
    let pct = ((level as i64 * 100) / scale as i64).clamp(0, 100);
    Ok(Some(format!("{pct}%")))
}

/// 当前状态信息 `(时间, 电量)`；带 10 秒缓存，JNI 失败时返回空串 / `None`。
pub fn info() -> (String, Option<String>) {
    {
        let g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = g.as_ref() {
            if c.at.elapsed() < REFRESH {
                return (c.clock.clone(), c.battery.clone());
            }
        }
    }
    let (clock, battery) = with_env(|env, context| {
        let clock = read_clock(env).unwrap_or_default();
        let battery = read_battery(env, context).unwrap_or(None);
        Ok((clock, battery))
    })
    .unwrap_or_else(|| (String::new(), None));
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *g = Some(Cached {
        at: Instant::now(),
        clock: clock.clone(),
        battery: battery.clone(),
    });
    (clock, battery)
}

pub fn clock_text() -> String {
    info().0
}

/// 本地日期时间 `yyyy-MM-dd HH:mm`（安卓端用 UTC 粗略换算，仅供书签 / 笔记条目显示）。
pub fn date_text() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64
        + 8 * 3600;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}")
}

pub fn battery_text() -> Option<String> {
    info().1
}