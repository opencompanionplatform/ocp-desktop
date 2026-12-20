//! A narrow, audited Windows FFI boundary. No notifications are displayed;
//! the only output is a conservative suppression decision for the Kernel.
//! This crate deliberately contains the sole unavoidable native unsafe call.

#![deny(unsafe_op_in_unsafe_fn)]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    AcceptsNotifications,
    UserNotPresent,
    Busy,
    InterruptionsSuppressed,
    DoNotDisturb,
    Unknown,
}

impl Availability {
    /// (do_not_disturb, session_unavailable): errors are fail-closed.
    #[must_use]
    pub const fn suppression(self) -> (bool, bool) {
        match self {
            Self::AcceptsNotifications | Self::Busy => (false, false),
            Self::UserNotPresent => (false, true),
            Self::InterruptionsSuppressed | Self::DoNotDisturb => (true, false),
            Self::Unknown => (true, true),
        }
    }
}

#[cfg(windows)]
fn from_windows_state(
    state: windows::Win32::UI::Shell::QUERY_USER_NOTIFICATION_STATE,
) -> Availability {
    use windows::Win32::UI::Shell::{
        QUNS_ACCEPTS_NOTIFICATIONS, QUNS_APP, QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE,
        QUNS_QUIET_TIME, QUNS_RUNNING_D3D_FULL_SCREEN,
    };
    if state == QUNS_ACCEPTS_NOTIFICATIONS {
        Availability::AcceptsNotifications
    } else if state == QUNS_NOT_PRESENT {
        Availability::UserNotPresent
    } else if state == QUNS_BUSY || state == QUNS_APP {
        // QUNS_BUSY means that Windows considers the desktop busy (for example
        // a normal Teams surface). It is not Windows Do Not Disturb and must
        // not silently make the Meeting Notes positive path impossible.
        Availability::Busy
    } else if state == QUNS_PRESENTATION_MODE
        || state == QUNS_QUIET_TIME
        || state == QUNS_RUNNING_D3D_FULL_SCREEN
    {
        Availability::InterruptionsSuppressed
    } else {
        Availability::Unknown
    }
}

#[cfg(windows)]
fn contains_utf16le(haystack: &[u8], needle: &str) -> bool {
    let needle = needle
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

#[cfg(windows)]
fn dnd_active_from_profile_bytes(profile: &[u8]) -> Option<bool> {
    // CloudStore's `Data` value is a binary envelope with an embedded UTF-16LE
    // profile name. It is *not* a UTF-16 string starting at byte zero: decoding
    // the whole value misaligns the embedded text and turns DND-off into
    // `Unknown`, which then fail-closes every proactive offer.
    if contains_utf16le(profile, "Microsoft.QuietHoursProfile.Unrestricted") {
        Some(false)
    } else if contains_utf16le(profile, "Microsoft.QuietHoursProfile.PriorityOnly")
        || contains_utf16le(profile, "Microsoft.QuietHoursProfile.AlarmsOnly")
    {
        Some(true)
    } else {
        None
    }
}

#[cfg(windows)]
fn query_current_quiet_hours_profile() -> Option<bool> {
    use windows::{
        core::w,
        Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY},
    };

    const KEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\CloudStore\\Store\\DefaultAccount\\Current\\{6e6b8bf5-bc80-4f63-84be-07d829723a20}$windows.data.donotdisturb.quiethourssettings\\windows.data.donotdisturb.quiethourssettings");
    let mut bytes = 0_u32;
    // SAFETY: The key/value names are static; this is a read-only size query.
    let size_result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            w!("Data"),
            RRF_RT_REG_BINARY,
            None,
            None,
            Some(&mut bytes),
        )
    };
    if !size_result.is_ok() || bytes == 0 || bytes > 16 * 1024 {
        return None;
    }
    let mut data = vec![0_u8; bytes as usize];
    // SAFETY: `data` owns the requested number of bytes. The current-user
    // CloudStore value is read only and contains no executable content.
    let value_result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            w!("Data"),
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if !value_result.is_ok() || bytes as usize > data.len() || bytes & 1 != 0 {
        return None;
    }
    dnd_active_from_profile_bytes(&data[..bytes as usize])
}

#[cfg(windows)]
fn availability_with_dnd(base: Availability, dnd_active: Option<bool>) -> Availability {
    if matches!(
        base,
        Availability::UserNotPresent | Availability::InterruptionsSuppressed
    ) {
        return base;
    }
    match dnd_active {
        Some(false) => base,
        Some(true) => Availability::DoNotDisturb,
        None => Availability::Unknown,
    }
}

/// Query current-session user notification availability. Unknown/failure
/// suppresses proactive suggestions instead of enabling them speculatively.
#[must_use]
pub fn query() -> Availability {
    #[cfg(windows)]
    {
        // SAFETY: No pointers or user data cross this call. The Windows API
        // returns one status enum for the current interactive session.
        unsafe {
            windows::Win32::UI::Shell::SHQueryUserNotificationState()
                .map(from_windows_state)
                .map(|base| availability_with_dnd(base, query_current_quiet_hours_profile()))
                .unwrap_or(Availability::Unknown)
        }
    }
    #[cfg(not(windows))]
    {
        Availability::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_states_preserve_busy_without_masquerading_as_dnd() {
        assert_eq!(
            Availability::AcceptsNotifications.suppression(),
            (false, false)
        );
        assert_eq!(Availability::UserNotPresent.suppression(), (false, true));
        assert_eq!(Availability::Busy.suppression(), (false, false));
        assert_eq!(
            Availability::InterruptionsSuppressed.suppression(),
            (true, false)
        );
        assert_eq!(Availability::DoNotDisturb.suppression(), (true, false));
        assert_eq!(Availability::Unknown.suppression(), (true, true));
    }

    #[cfg(windows)]
    #[test]
    fn windows_notification_states_map_conservatively() {
        use windows::Win32::UI::Shell::*;
        assert_eq!(
            from_windows_state(QUNS_ACCEPTS_NOTIFICATIONS),
            Availability::AcceptsNotifications
        );
        assert_eq!(
            from_windows_state(QUNS_NOT_PRESENT),
            Availability::UserNotPresent
        );
        assert_eq!(from_windows_state(QUNS_APP), Availability::Busy);
        assert_eq!(from_windows_state(QUNS_BUSY), Availability::Busy);
        for state in [
            QUNS_PRESENTATION_MODE,
            QUNS_QUIET_TIME,
            QUNS_RUNNING_D3D_FULL_SCREEN,
        ] {
            assert_eq!(
                from_windows_state(state),
                Availability::InterruptionsSuppressed
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn quiet_hours_profile_is_distinct_from_busy() {
        assert_eq!(
            availability_with_dnd(Availability::Busy, Some(false)),
            Availability::Busy
        );
        assert_eq!(
            availability_with_dnd(Availability::Busy, Some(true)),
            Availability::DoNotDisturb
        );
        assert_eq!(
            availability_with_dnd(Availability::AcceptsNotifications, None),
            Availability::Unknown
        );
    }

    #[cfg(windows)]
    #[test]
    fn unrestricted_profile_allows_busy_teams_but_dnd_profiles_do_not() {
        let encoded = |profile: &str| {
            let mut bytes = vec![0x43, 0x42, 0x01]; // opaque CloudStore prefix
            bytes.extend(value_utf16le(profile));
            bytes
        };
        assert_eq!(
            dnd_active_from_profile_bytes(&encoded("Microsoft.QuietHoursProfile.Unrestricted")),
            Some(false)
        );
        assert_eq!(
            dnd_active_from_profile_bytes(&encoded("Microsoft.QuietHoursProfile.PriorityOnly")),
            Some(true)
        );
        assert_eq!(dnd_active_from_profile_bytes(b"invalid"), None);
    }

    #[cfg(windows)]
    fn value_utf16le(value: &str) -> Vec<u8> {
        value.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }
}
