//! Desktop offscreen capture helpers (`capture` feature): render a game into an
//! image the tool allocates, with no OS window, for store screenshots and
//! recordings at any resolution.
//!
//! [`headless`] adjusts the plugin group, [`attach_image_target`] points a
//! camera at a new image, and [`fixed_clock`] makes frame timing repeatable.
//! Use [`FrameWriter`] to save a still or an ordered sequence of PNG frames.
//!
//! ```no_run
//! use bevy::prelude::*;
//! use bevy_ios_toolkit::capture;
//!
//! let (width, height) = capture::parse_size("1320x2868").unwrap();
//! let mut app = App::new();
//! app.add_plugins(capture::headless(DefaultPlugins.build()));
//! let image = app
//!     .world_mut()
//!     .resource_mut::<Assets<Image>>()
//!     .add(capture::target_image(width, height));
//! // The game's own scale factor.
//! app.world_mut()
//!     .spawn((Camera2d, capture::image_target(image, 1.0)));
//! ```
//!
//! An image target is not eligible for Bevy's primary-window UI fallback, so
//! mark the capture camera `IsDefaultUiCamera` when it should draw the UI.

use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use bevy::{
    app::{PluginGroupBuilder, ScheduleRunnerPlugin},
    camera::{ImageRenderTarget, RenderTarget},
    ecs::{entity::EntityHashMap, system::EntityCommands},
    prelude::*,
    render::{
        RenderPlugin,
        pipelined_rendering::PipelinedRenderingPlugin,
        render_resource::{TextureFormat, TextureUsages},
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
    time::TimeUpdateStrategy,
    window::WindowResolution,
    winit::WinitPlugin,
};

/// Configure `plugins` for windowless rendering: compile pipelines before the
/// frame that needs them, and remove the window backend and pipelined
/// rendering. Plugins the group lacks are skipped; `RenderPlugin` must be
/// present and is replaced with its defaults plus synchronous compilation.
pub fn headless(plugins: PluginGroupBuilder) -> PluginGroupBuilder {
    let mut plugins = plugins.set(RenderPlugin {
        synchronous_pipeline_compilation: true,
        ..default()
    });
    if plugins.enabled::<WinitPlugin>() {
        plugins = plugins.disable::<WinitPlugin>();
    }
    if plugins.enabled::<PipelinedRenderingPlugin>() {
        plugins = plugins.disable::<PipelinedRenderingPlugin>();
    }
    plugins
}

/// A `width` x `height` sRGB RGBA8 render target, in physical pixels, that can
/// be copied back to the CPU.
pub fn target_image(width: u32, height: u32) -> Image {
    let mut image = Image::new_target_texture(width, height, TextureFormat::Rgba8UnormSrgb, None);
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    image
}

/// A camera target rendering into `handle` at `scale_factor`, the image's
/// counterpart to a window's scale factor.
pub fn image_target(handle: Handle<Image>, scale_factor: f32) -> RenderTarget {
    RenderTarget::Image(ImageRenderTarget {
        handle,
        scale_factor,
    })
}

/// Allocate a `width` x `height` [`target_image`] in `images` and point
/// `camera` at it with [`image_target`] at `scale_factor`. Returns the image,
/// for reading the capture back.
///
/// ```no_run
/// use bevy::prelude::*;
/// use bevy_ios_toolkit::capture;
///
/// #[derive(Component)]
/// struct MainCamera;
///
/// fn retarget(
///     mut commands: Commands,
///     mut images: ResMut<Assets<Image>>,
///     camera: Single<Entity, With<MainCamera>>,
/// ) {
///     let mut camera = commands.entity(*camera);
///     capture::attach_image_target(&mut camera, &mut images, 1320, 2868, 3.0);
/// }
/// ```
pub fn attach_image_target(
    camera: &mut EntityCommands,
    images: &mut Assets<Image>,
    width: u32,
    height: u32,
    scale_factor: f32,
) -> Handle<Image> {
    let handle = images.add(target_image(width, height));
    camera.insert(image_target(handle.clone(), scale_factor));
    handle
}

/// A window of `width` x `height` physical pixels at `scale_factor` pixels per
/// point, so the layout sees `width / scale_factor` by `height /
/// scale_factor` points: a store-size capture laid out like the device. A
/// scale that is not finite and positive is treated as 1. The scale always
/// overrides the backend's, which a windowless capture does not have.
///
/// ```
/// use bevy_ios_toolkit::capture;
///
/// let phone = capture::window_resolution(1320, 2868, 3.0);
/// assert_eq!((phone.width(), phone.height()), (440.0, 956.0));
/// assert_eq!(phone.physical_width(), 1320);
/// ```
pub fn window_resolution(width: u32, height: u32, scale_factor: f32) -> WindowResolution {
    let scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    WindowResolution::new(width, height).with_scale_factor_override(scale_factor)
}

/// Advance time by exactly `1 / fps` seconds per app update, whatever the
/// wall clock does, and return that frame length. An `fps` of zero is treated
/// as one.
///
/// Raises `Time<Virtual>`'s maximum delta so low rates are not clamped, and
/// adds `ScheduleRunnerPlugin::run_loop` at the same period unless a runner is
/// already present (nothing drives the app without `WinitPlugin`).
pub fn fixed_clock(app: &mut App, fps: u32) -> Duration {
    let frame = Duration::from_secs_f64(1.0 / f64::from(fps.max(1)));
    app.insert_resource(TimeUpdateStrategy::ManualDuration(frame));
    let mut virtual_time = app.world_mut().get_resource_or_init::<Time<Virtual>>();
    let max_delta = virtual_time.max_delta().max(frame);
    virtual_time.set_max_delta(max_delta);
    if !app.is_plugin_added::<ScheduleRunnerPlugin>() {
        app.add_plugins(ScheduleRunnerPlugin::run_loop(frame));
    }
    frame
}

/// Parse `WIDTHxHEIGHT` (for example `1320x2868`) into non-zero dimensions.
/// The separator may be `x` or `X`, and whitespace around either number is
/// ignored.
pub fn parse_size(value: &str) -> Result<(u32, u32), String> {
    let Some((width, height)) = value.split_once(['x', 'X']) else {
        return Err("must look like 1320x2868".to_string());
    };
    let width = width
        .trim()
        .parse::<u32>()
        .map_err(|error| format!("invalid width: {error}"))?;
    let height = height
        .trim()
        .parse::<u32>()
        .map_err(|error| format!("invalid height: {error}"))?;
    if width == 0 || height == 0 {
        return Err("dimensions must be non-zero".to_string());
    }
    Ok((width, height))
}

/// Parse a finite number of at least zero.
pub fn parse_non_negative(value: &str) -> Result<f32, String> {
    let value = value
        .parse::<f32>()
        .map_err(|error| format!("must be a number: {error}"))?;
    if value.is_finite() && value >= 0.0 {
        Ok(value)
    } else {
        Err("must be a finite non-negative number".to_string())
    }
}

/// Saves screenshots as RGB PNG files at a fixed physical size.
///
/// Insert this resource once per capture session. Give each frame a distinct
/// path when requesting it. Readbacks may complete in any order. Stop issuing
/// requests on [`Self::error`] and wait for [`Self::pending`] to reach zero
/// before replacing the writer. Set a timeout in the driver in case the
/// renderer never returns a frame.
///
/// ```no_run
/// use bevy::{prelude::*, render::view::screenshot::Screenshot};
/// use bevy_ios_toolkit::capture::FrameWriter;
///
/// // Register this system once the camera is ready. For a still, use 1 frame.
/// const FRAMES: usize = 60;
/// fn record(mut commands: Commands, mut frames: ResMut<FrameWriter>,
///           mut next: Local<usize>, mut exit: MessageWriter<AppExit>) {
///     if let Some(error) = frames.error() {
///         eprintln!("{error}");
///         exit.write(AppExit::error());
///     } else if *next < FRAMES {
///         let path = format!("frame-{:04}.png", *next);
///         frames.request(&mut commands, Screenshot::primary_window(), path);
///         *next += 1;
///     } else if frames.written() == FRAMES {
///         exit.write(AppExit::Success);
///     }
/// }
///
/// let mut app = App::new();
/// app.insert_resource(FrameWriter::new(UVec2::new(1280, 720)))
///    .add_systems(Update, record);
/// ```
#[derive(Resource)]
pub struct FrameWriter {
    size: UVec2,
    visibility: Option<(u8, usize)>,
    pending: EntityHashMap<PathBuf>,
    written: usize,
    error: Option<String>,
    blank: bool,
    exclusive: bool,
}

impl FrameWriter {
    /// Expect frames of this size in pixels. Dark frames are valid by default.
    pub fn new(size: UVec2) -> Self {
        Self {
            size,
            visibility: None,
            pending: default(),
            written: 0,
            error: None,
            blank: false,
            exclusive: false,
        }
    }

    /// Reject frames unless at least `minimum` pixels have an RGB channel
    /// strictly above `threshold`. This can catch a camera that is still warming up.
    pub fn with_visibility_check(mut self, threshold: u8, minimum: usize) -> Self {
        self.visibility = Some((threshold, minimum));
        self
    }

    /// Require each output file to be new. The check happens when the frame
    /// is written, so an existing file is safe even if it appeared after the request.
    pub fn create_new(mut self) -> Self {
        self.exclusive = true;
        self
    }

    /// Clear a failed visibility check so the caller can request another still.
    /// Returns false for other errors, outstanding readbacks or a started sequence.
    /// The caller chooses the warm-up delay and retry limit.
    pub fn retry_blank(&mut self) -> bool {
        if !self.blank || self.written != 0 || !self.pending.is_empty() {
            return false;
        }
        self.blank = false;
        self.error = None;
        true
    }

    /// Capture a window or offscreen target and return the screenshot entity.
    /// Request at most one screenshot per target per update. The destination
    /// directory must exist. Each completed frame is encoded on the main thread.
    pub fn request(
        &mut self,
        commands: &mut Commands,
        screenshot: Screenshot,
        path: impl Into<PathBuf>,
    ) -> Entity {
        let entity = commands.spawn(screenshot).observe(write_frame).id();
        self.pending.insert(entity, path.into());
        entity
    }

    /// Readbacks still outstanding, including any scheduled before a failure.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Number of frames successfully written to disk.
    pub fn written(&self) -> usize {
        self.written
    }

    /// The first failure with its destination path. Subsequent readbacks are discarded.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn save(&mut self, frame: &Image, path: &Path) -> Result<(), String> {
        if frame.size() != self.size || self.size.min_element() == 0 {
            return Err(format!(
                "expected non-empty size {}, got {}",
                self.size,
                frame.size()
            ));
        }
        // Screenshots can store brightness in the alpha channel.
        let rgb = frame
            .clone()
            .try_into_dynamic()
            .map_err(|e| e.to_string())?
            .into_rgb8();
        if let Some((threshold, minimum)) = self.visibility {
            let count = rgb
                .pixels()
                .filter(|pixel| pixel.0.iter().any(|&c| c > threshold))
                .take(minimum)
                .count();
            if count < minimum {
                self.blank = true;
                return Err(format!(
                    "only {count} pixels above {threshold}, expected at least {minimum}"
                ));
            }
        }
        let file = if self.exclusive {
            File::create_new(path)
        } else {
            File::create(path)
        }
        .map_err(|e| e.to_string())?;
        let mut output = BufWriter::new(file);
        rgb.write_to(&mut output, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        output.flush().map_err(|e| e.to_string())
    }
}

fn write_frame(event: On<ScreenshotCaptured>, mut writer: ResMut<FrameWriter>) {
    let Some(path) = writer.pending.remove(&event.entity) else {
        return;
    };
    if writer.error.is_some() {
        return;
    }
    match writer.save(&event.image, &path) {
        Ok(()) => writer.written += 1,
        Err(error) => writer.error = Some(format!("{}: {error}", path.display())),
    }
}

#[cfg(test)]
mod tests;
