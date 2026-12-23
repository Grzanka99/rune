//! Lets the window tell a Wayland compositor how bright linear light is, in place of the driver.

/// Describes a `wl_surface`'s content to the compositor as extended linear sRGB (`true`), or
/// withdraws that description (`false`) so the driver or a CPU buffer can own its colours.
pub type LinearTagger = Box<dyn Fn(bool) + Send + Sync>;

/// Makes `tagger` describe `surface` while it presents `ExtendedSrgbLinear`. The Vulkan driver
/// tags such a surface without saying how bright `1.0` is, and compositors guess differently.
///
/// Swapchains then use `VK_COLOR_SPACE_PASS_THROUGH_EXT`; a driver without it keeps tagging the
/// surface itself. Only the first tagger counts, and it must be set before the first configure.
/// Returns whether it was kept: `false` on backends other than Vulkan.
#[cfg_attr(not(all(target_os = "linux", not(feature = "test-gpu-noop"))), allow(unused_variables))]
pub fn set_surface_linear_tagger(surface: &crate::Surface<'_>, tagger: LinearTagger) -> bool {
    #[cfg(all(target_os = "linux", not(feature = "test-gpu-noop")))]
    return surface.with_raw(|s| s.surface_handle.linear_tagger.set(tagger).is_ok()).unwrap_or(false);
    #[cfg(not(all(target_os = "linux", not(feature = "test-gpu-noop"))))]
    false
}
