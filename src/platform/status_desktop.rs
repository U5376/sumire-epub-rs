//! 桌面端状态信息（时间 HH:MM 与电量百分比）：Win32 取本地时间与电源状态。
//! 与安卓端 `status.rs` 暴露同一套 `info() / clock_text() / battery_text()` 接口。

#[cfg(windows)]
#[repr(C)]
struct SysTime {
    year: u16,
    month: u16,
    dow: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(t: *mut SysTime);
}

#[cfg(windows)]
#[repr(C)]
struct PowerStatus {
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
    battery_full_life_time: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetSystemPowerStatus(status: *mut PowerStatus) -> i32;
}

pub fn clock_text() -> String {
    #[cfg(windows)]
    {
        let mut t = SysTime {
            year: 0,
            month: 0,
            dow: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            ms: 0,
        };
        unsafe {
            GetLocalTime(&mut t);
        }
        format!("{:02}:{:02}", t.hour, t.minute)
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

/// 本地日期时间 `yyyy-MM-dd HH:mm`（书签 / 笔记条目显示用，精确到分钟）。
pub fn date_text() -> String {
    #[cfg(windows)]
    {
        let mut t = SysTime {
            year: 0,
            month: 0,
            dow: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            ms: 0,
        };
        unsafe {
            GetLocalTime(&mut t);
        }
        format!("{:04}-{:02}-{:02} {:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute)
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

pub fn battery_text() -> Option<String> {
    #[cfg(windows)]
    {
        let mut s = PowerStatus {
            ac_line_status: 255,
            battery_flag: 255,
            battery_life_percent: 255,
            system_status_flag: 0,
            battery_life_time: u32::MAX,
            battery_full_life_time: u32::MAX,
        };
        unsafe {
            GetSystemPowerStatus(&mut s);
        }
        // 255 = unknown；battery_flag & 128 = 无电池（台式机）
        if s.battery_life_percent != 255 && s.battery_flag & 128 == 0 {
            return Some(format!("{}%", s.battery_life_percent));
        }
        None
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// `(时间, 电量)`：桌面端电量可能没有（台式机）。
pub fn info() -> (String, Option<String>) {
    (clock_text(), battery_text())
}