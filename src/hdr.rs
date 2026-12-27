//! Find out whether a screen has HDR on, and how bright it is.
//!
//! Ask Windows for a normal 8 bit picture on an HDR screen and it clips everything above 80 nits in
//! an HDR game to pure white. So there we capture 16 bit and convert it ourselves: white in the game
//! becomes white in the clip, and anything brighter gently rolls off towards it.
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::*;

/// A screen that has HDR turned on.
#[derive(Clone, Copy, Debug)]
pub struct HdrScreen {
    /// How bright normal white is, in steps of 80 nits.
    pub white: f32,
    /// How bright the screen can go, relative to that white.
    pub peak: f32,
    target: (LUID, u32),
}

/// Is HDR on for this screen?
///
/// `None`: can't tell right now. While a game changes display mode the screen is gone for a moment;
/// just ask again shortly. `Some(None)`: HDR is definitely off.
pub fn screen(mon: HMONITOR) -> Option<Option<HdrScreen>> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let d = (0..).map_while(|i| f.EnumAdapters1(i).ok()).find_map(|a| {
            (0..)
                .map_while(|j| a.EnumOutputs(j).ok())
                .filter_map(|o| o.cast::<IDXGIOutput6>().ok()?.GetDesc1().ok())
                .find(|d| d.Monitor == mon)
        })?;
        if d.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
            return Some(None);
        }
        let target = target_of(&d.DeviceName)?;
        let white = white_of(target)?;
        Some(Some(HdrScreen { white, peak: (d.MaxLuminance.clamp(400.0, 4000.0) / 80.0 / white).max(1.5), target }))
    }
}

impl HdrScreen {
    #[cfg(test)]
    pub(crate) fn for_test(white: f32, peak: f32) -> Self {
        Self { white, peak, target: Default::default() }
    }

    /// The "SDR brightness" slider in Windows may have moved. Returns whether it did.
    pub fn refresh(&mut self) -> bool {
        match white_of(self.target) {
            Some(w) if w != self.white => {
                self.peak *= self.white / w;
                self.white = w;
                true
            }
            _ => false,
        }
    }
}

/// Find the number Windows uses for the brightness of a screen name (\\.\DISPLAY1).
fn target_of(name: &[u16; 32]) -> Option<(LUID, u32)> {
    unsafe {
        let (mut np, mut nm) = (0, 0);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).ok().ok()?;
        let (mut p, mut m) =
            (vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize], vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize]);
        QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, p.as_mut_ptr(), &mut nm, m.as_mut_ptr(), None).ok().ok()?;
        p[..np as usize].iter().find_map(|p| {
            let mut n = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            n.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of_val(&n) as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            };
            (DisplayConfigGetDeviceInfo(&mut n.header) == 0 && n.viewGdiDeviceName == *name)
                .then_some((p.targetInfo.adapterId, p.targetInfo.id))
        })
    }
}

fn white_of((adapter, id): (LUID, u32)) -> Option<f32> {
    let mut w = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
    w.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
        size: size_of_val(&w) as u32,
        adapterId: adapter,
        id,
    };
    (unsafe { DisplayConfigGetDeviceInfo(&mut w.header) } == 0 && w.SDRWhiteLevel > 0).then_some(w.SDRWhiteLevel as f32 / 1000.0)
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn missing_screen_is_not_the_same_as_hdr_off() {
        assert!(screen(HMONITOR(0x7fff_fff0 as _)).is_none());
    }
}
