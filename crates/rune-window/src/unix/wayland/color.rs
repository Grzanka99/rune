//! `wp_color_management_v1`: how bright the screen behind a window gets, and what `1.0` means in the
//! window's linear light.

use std::sync::{Mutex, PoisonError};
use std::sync::atomic::Ordering;

use rune_wayland::protocol::wl_surface::WlSurface;
use rune_wayland::wp::color_management::v1::client::wp_color_management_surface_feedback_v1::{
    self, WpColorManagementSurfaceFeedbackV1,
};
use rune_wayland::wp::color_management::v1::client::wp_color_management_surface_v1::{
    self, WpColorManagementSurfaceV1,
};
use rune_wayland::wp::color_management::v1::client::wp_color_manager_v1::{
    self, Feature, Primaries, RenderIntent, TransferFunction, WpColorManagerV1,
};
use rune_wayland::wp::color_management::v1::client::wp_image_description_creator_params_v1::{
    self, WpImageDescriptionCreatorParamsV1,
};
use rune_wayland::wp::color_management::v1::client::wp_image_description_info_v1::{
    self, WpImageDescriptionInfoV1,
};
use rune_wayland::wp::color_management::v1::client::wp_image_description_v1::{
    self, WpImageDescriptionV1,
};
use rune_wayland::{Connection, Dispatch, QueueHandle, WEnum};

use crate::event::WindowEvent;
use crate::platform::wayland::WaylandDisplayLevels;
use crate::window::WindowId;

use super::state::{WaylandState, WindowObjectData};

/// The compositor's colour manager and what it said it can do.
pub(crate) struct ColorManager {
    proxy: WpColorManagerV1,
    parametric: bool,
    set_luminances: bool,
    ext_linear: bool,
    srgb_primaries: bool,
    /// Linear sRGB with the compositor's own idea of `1.0`, used until a window's screen is known.
    fallback: Option<WpImageDescriptionV1>,
}

impl ColorManager {
    pub(crate) fn new(proxy: WpColorManagerV1) -> Self {
        Self {
            proxy,
            parametric: false,
            set_luminances: false,
            ext_linear: false,
            srgb_primaries: false,
            fallback: None,
        }
    }

    const fn describes_linear(&self) -> bool {
        self.parametric && self.set_luminances && self.ext_linear && self.srgb_primaries
    }

    /// Starts following the screen behind `surface`, or `None` when linear light can't be described.
    pub(crate) fn watch(
        &self,
        surface: &WlSurface,
        qh: &QueueHandle<WaylandState>,
        window: WindowId,
    ) -> Option<WindowColor> {
        let fallback = self.fallback.clone()?;
        let feedback = self.proxy.get_surface_feedback(surface, qh, WindowObjectData(window));
        feedback.get_preferred_parametric(qh, DescriptionRole::Preferred(window));
        Some(WindowColor {
            manager: self.proxy.clone(),
            wl_surface: surface.clone(),
            qh: qh.clone(),
            feedback,
            tag: None,
            fallback,
            linear: None,
            levels: None,
        })
    }
}

/// Asks for linear sRGB whose `1.0` is the screen's reference white, or the compositor's default
/// without `levels`.
fn describe_linear(
    manager: &WpColorManagerV1,
    qh: &QueueHandle<WaylandState>,
    levels: Option<Luminances>,
    role: DescriptionRole,
) {
    let params = manager.create_parametric_creator(qh, ());
    params.set_tf_named(TransferFunction::ExtLinear);
    params.set_primaries_named(Primaries::Srgb);
    if let Some(l) = levels {
        params.set_luminances(l.min, l.reference, l.reference);
    }
    params.create(qh, role);
}

/// One window's colour objects.
pub(crate) struct WindowColor {
    manager: WpColorManagerV1,
    wl_surface: WlSurface,
    qh: QueueHandle<WaylandState>,
    feedback: WpColorManagementSurfaceFeedbackV1,
    /// Alive while the window, not the driver, owns the surface's colours: only one may exist.
    tag: Option<WpColorManagementSurfaceV1>,
    fallback: WpImageDescriptionV1,
    linear: Option<WpImageDescriptionV1>,
    pub(crate) levels: Option<WaylandDisplayLevels>,
}

impl WindowColor {
    /// Tags the surface as linear light, or gives its colours back. Applies on the next commit.
    pub(crate) fn set_linear(&mut self, on: bool) {
        if !on {
            if let Some(tag) = self.tag.take() {
                tag.destroy();
            }
            return;
        }
        if self.tag.is_none() {
            self.tag = Some(self.manager.get_surface(&self.wl_surface, &self.qh, ()));
            self.apply();
        }
    }

    fn apply(&self) {
        if let Some(tag) = &self.tag {
            let description = self.linear.as_ref().unwrap_or(&self.fallback);
            tag.set_image_description(description, RenderIntent::Perceptual);
        }
    }

    /// Must run before the `wl_surface` is destroyed.
    pub(crate) fn destroy(mut self) {
        self.set_linear(false);
        self.feedback.destroy();
        if let Some(linear) = self.linear.take() {
            linear.destroy();
        }
    }
}

/// What a `wp_image_description_v1` was asked for.
#[derive(Debug, Clone, Copy)]
pub(crate) enum DescriptionRole {
    Fallback,
    /// The compositor's description of the screen behind this window.
    Preferred(WindowId),
    /// Our linear light, scaled to that screen.
    Linear(WindowId),
}

/// `luminances` as sent: `min` in 1/10,000 nits, the rest in nits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Luminances {
    pub(crate) min: u32,
    pub(crate) max: u32,
    pub(crate) reference: u32,
}

/// Collects one `wp_image_description_info_v1` until `done`.
#[derive(Debug, Default)]
pub(crate) struct ScreenInfo {
    pub(crate) luminances: Option<Luminances>,
    pub(crate) target_max: Option<u32>,
}

impl ScreenInfo {
    /// The screen's levels, or `None` when they are missing or make no sense.
    pub(crate) fn levels(&self) -> Option<(Luminances, WaylandDisplayLevels)> {
        let l = self.luminances?;
        if u64::from(l.reference) * 10_000 <= u64::from(l.min) {
            return None;
        }
        // The target is what the screen can show; the primary range may be the whole of PQ.
        let peak = self.target_max.filter(|&max| max > 0).unwrap_or(l.max).max(l.reference);
        #[allow(clippy::cast_precision_loss)]
        let levels = WaylandDisplayLevels { peak_nits: peak as f32, white_nits: l.reference as f32 };
        Some((l, levels))
    }
}

pub(crate) struct InfoData {
    window: WindowId,
    info: Mutex<ScreenInfo>,
}

impl WaylandState {
    fn with_color<R>(&self, window: WindowId, f: impl FnOnce(&mut WindowColor) -> R) -> Option<R> {
        let win = self.windows.get(&window)?;
        let mut st = win.lock().unwrap_or_else(PoisonError::into_inner);
        st.color.as_mut().map(f)
    }
}

impl Dispatch<WpColorManagerV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &WpColorManagerV1,
        event: wp_color_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use wp_color_manager_v1::Event;
        let Some(manager) = state.color_manager.as_mut() else { return };
        match event {
            Event::SupportedFeature { feature: WEnum::Value(Feature::Parametric) } => {
                manager.parametric = true;
            }
            Event::SupportedFeature { feature: WEnum::Value(Feature::SetLuminances) } => {
                manager.set_luminances = true;
            }
            Event::SupportedTfNamed { tf: WEnum::Value(TransferFunction::ExtLinear) } => {
                manager.ext_linear = true;
            }
            Event::SupportedPrimariesNamed { primaries: WEnum::Value(Primaries::Srgb) } => {
                manager.srgb_primaries = true;
            }
            Event::Done if manager.describes_linear() => {
                describe_linear(proxy, qh, None, DescriptionRole::Fallback);
            }
            _ => {}
        }
    }
}

impl Dispatch<WpColorManagementSurfaceFeedbackV1, WindowObjectData> for WaylandState {
    fn event(
        _state: &mut Self,
        proxy: &WpColorManagementSurfaceFeedbackV1,
        event: wp_color_management_surface_feedback_v1::Event,
        data: &WindowObjectData,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use wp_color_management_surface_feedback_v1::Event;
        if matches!(event, Event::PreferredChanged { .. } | Event::PreferredChanged2 { .. }) {
            proxy.get_preferred_parametric(qh, DescriptionRole::Preferred(data.0));
        }
    }
}

impl Dispatch<WpImageDescriptionV1, DescriptionRole> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &WpImageDescriptionV1,
        event: wp_image_description_v1::Event,
        role: &DescriptionRole,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use wp_image_description_v1::Event;
        if !matches!(event, Event::Ready { .. } | Event::Ready2 { .. }) {
            proxy.destroy();
            return;
        }
        match *role {
            DescriptionRole::Fallback => {
                if let Some(manager) = state.color_manager.as_mut() {
                    manager.fallback = Some(proxy.clone());
                }
            }
            DescriptionRole::Preferred(window) => {
                proxy.get_information(qh, InfoData { window, info: Mutex::default() });
                proxy.destroy();
            }
            DescriptionRole::Linear(window) => {
                let tagged = state.with_color(window, |color| {
                    if let Some(old) = color.linear.replace(proxy.clone()) {
                        old.destroy();
                    }
                    color.apply();
                    color.tag.is_some()
                });
                match tagged {
                    // The new description shows from the next frame on.
                    Some(true) => {
                        if let Some(flag) = state.redraw_flags.get(&window) {
                            flag.store(true, Ordering::Release);
                            state.dispatched_events = true;
                        }
                    }
                    Some(false) => {}
                    None => proxy.destroy(),
                }
            }
        }
    }
}

impl Dispatch<WpImageDescriptionInfoV1, InfoData> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WpImageDescriptionInfoV1,
        event: wp_image_description_info_v1::Event,
        data: &InfoData,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use wp_image_description_info_v1::Event;
        let mut info = data.info.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            Event::Luminances { min_lum, max_lum, reference_lum } => {
                info.luminances = Some(Luminances { min: min_lum, max: max_lum, reference: reference_lum });
            }
            Event::TargetLuminance { max_lum, .. } => info.target_max = Some(max_lum),
            Event::Done => {
                let Some((luminances, levels)) = info.levels() else { return };
                let changed = state.with_color(data.window, |color| {
                    describe_linear(
                        &color.manager,
                        qh,
                        Some(luminances),
                        DescriptionRole::Linear(data.window),
                    );
                    color.levels.replace(levels) != Some(levels)
                });
                if changed == Some(true) {
                    state.events_sink.push_window_event(WindowEvent::ScreenChanged, data.window);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WpColorManagementSurfaceV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &WpColorManagementSurfaceV1,
        _event: wp_color_management_surface_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpImageDescriptionCreatorParamsV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &WpImageDescriptionCreatorParamsV1,
        _event: wp_image_description_creator_params_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod tests;
