//! Where pages are drawn. Every page has a layer of its own, which the browser
//! shows in its window by number, so finished frames are never copied.

use dpi::PhysicalSize;
use euclid::default::Size2D;
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::{NSNumber, NSPoint, NSRect, NSSize, NSString};
use servo::{DeviceIntRect, RenderingContext, RgbaImage};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ptr,
    rc::Rc,
    sync::Arc,
};
use surfman::{
    Adapter, Connection, Context, ContextAttributeFlags, ContextAttributes, Device, Error, GLVersion, Surface, SurfaceAccess,
    SurfaceTexture, SurfaceType,
};

#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFBundleGetMainBundle() -> *mut std::ffi::c_void;
    fn CFBundleGetLocalInfoDictionary(b: *mut std::ffi::c_void) -> *const std::ffi::c_void;
}

/// Hands memory that was freed back to the system.
pub fn give_back() {
    unsafe extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: a documented call; null means every zone, and 0 all it can.
    unsafe {
        malloc_zone_pressure_relief(ptr::null_mut(), 0);
    }
}

/// Reads the program's own description before any thread is started. macOS
/// crashes when two threads are the first to ask for it, as Servo's do.
pub fn settle() {
    // SAFETY: documented calls; the result is only looked up, not used.
    unsafe {
        let _ = CFBundleGetLocalInfoDictionary(CFBundleGetMainBundle());
    }
}

/// Locks this process in, since Servo's own sandbox does not work on Apple
/// chips yet. A page that breaks out can still not start programs, read the
/// person's files or change anything but this profile's folder.
pub fn confine(data: &std::path::Path) {
    unsafe extern "C" {
        fn sandbox_init(profile: *const i8, flags: u64, error: *mut *mut i8) -> i32;
    }
    let data = data.canonicalize().unwrap_or_else(|_| data.into());
    let quoted = |p: &std::path::Path| p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    let home = std::env::home_dir().unwrap_or_else(|| "/Users".into());
    let rules = format!(
        r#"(version 1)(allow default)(deny process-exec*)(deny process-fork)
(deny file-read-data file-write* (subpath "/Users") (subpath "/Volumes") (subpath "{home}"))
(deny file-write* (subpath "/Applications") (subpath "/Library") (subpath "/opt") (subpath "/usr/local"))
(allow file-read* (subpath "{home}/Library/Fonts") (literal "{exe}"))
(allow file-read* file-write* (subpath "{data}"))"#,
        home = quoted(&home),
        exe = quoted(&std::env::current_exe().unwrap_or_default()),
        data = quoted(&data),
    );
    let Ok(rules) = std::ffi::CString::new(rules) else { std::process::exit(2) };
    let mut why = ptr::null_mut();
    // SAFETY: a C string that lives through the call, and a place for an error.
    if unsafe { sandbox_init(rules.as_ptr().cast(), 0, &raw mut why) } != 0 {
        eprintln!("could not lock the engine in");
        std::process::exit(2);
    }
}

/// One on show, one the system may still be reading, one being drawn.
const SPARES: usize = 2;

pub struct Screen {
    size: Cell<PhysicalSize<u32>>,
    scale: Cell<f64>,
    device: RefCell<Device>,
    context: RefCell<Context>,
    gleam: Rc<dyn gleam::gl::Gl>,
    glow: Arc<glow::Context>,
    spares: RefCell<VecDeque<Surface>>,
    layer: Retained<AnyObject>,
    remote: Retained<AnyObject>,
}

fn class(name: &std::ffi::CStr) -> &'static AnyClass {
    AnyClass::get(name).expect("part of macOS")
}

fn units(s: PhysicalSize<u32>) -> Size2D<i32> {
    Size2D::new(s.width as i32, s.height as i32)
}

impl Screen {
    pub fn new(size: PhysicalSize<u32>, scale: f64) -> Result<Self, Error> {
        let connection = Connection::new()?;
        let adapter = connection.create_low_power_adapter()?;
        let device = connection.create_device(&adapter)?;
        let flags = ContextAttributeFlags::ALPHA | ContextAttributeFlags::DEPTH | ContextAttributeFlags::STENCIL;
        let wanted = device.create_context_descriptor(&ContextAttributes { flags, version: GLVersion::new(3, 2) })?;
        let mut context = device.create_context(&wanted, None)?;
        let surface = device.create_surface(&context, SurfaceAccess::GPUOnly, SurfaceType::Generic { size: units(size) })?;
        device.bind_surface_to_context(&mut context, surface).map_err(|(e, _)| e)?;
        device.make_context_current(&context)?;
        // SAFETY: the context is current, and the functions are its own.
        let (gleam, glow) = unsafe {
            (
                gleam::gl::GlFns::load_with(|n| device.get_proc_address(&context, n)),
                glow::Context::from_loader_function(|n| device.get_proc_address(&context, n)),
            )
        };
        // SAFETY: standard layer calls, plus the class every browser on macOS
        // uses to show one process's drawing in another's window.
        let (layer, remote) = unsafe {
            let layer: Retained<AnyObject> = msg_send![class(c"CALayer"), new];
            let none: *mut AnyObject = ptr::null_mut();
            let remote: Retained<AnyObject> = msg_send![class(c"CAContext"), remoteContextWithOptions: none];
            let holder: Retained<AnyObject> = msg_send![class(c"CALayer"), new];
            let _: () = msg_send![&holder, addSublayer: &*layer];
            let _: () = msg_send![&remote, setLayer: &*holder];
            (layer, remote)
        };
        let s = Screen {
            size: Cell::new(size),
            scale: Cell::new(scale),
            device: RefCell::new(device),
            context: RefCell::new(context),
            gleam,
            glow: Arc::new(glow),
            spares: RefCell::default(),
            layer,
            remote,
        };
        Ok(s)
    }

    pub fn number(&self) -> u32 {
        // SAFETY: a plain number property.
        unsafe { msg_send![&self.remote, contextId] }
    }

    pub fn set_scale(&self, scale: f64) {
        self.scale.set(scale);
    }

    /// Lets go of the surfaces only needed while things move.
    pub fn rest(&self) {
        let spares: Vec<Surface> = self.spares.borrow_mut().drain(..).collect();
        spares.into_iter().for_each(|s| self.drop_surface(s));
    }

    fn drop_surface(&self, mut s: Surface) {
        let _ = self.device.borrow().destroy_surface(&mut self.context.borrow_mut(), &mut s);
    }

    fn fresh(&self) -> Result<Surface, Error> {
        let kind = SurfaceType::Generic { size: units(self.size.get()) };
        self.device.borrow_mut().create_surface(&self.context.borrow(), SurfaceAccess::GPUOnly, kind)
    }

    fn bind(&self, s: Surface) {
        let r = self.device.borrow().bind_surface_to_context(&mut self.context.borrow_mut(), s);
        if let Err((e, s)) = r {
            eprintln!("could not draw: {e:?}");
            self.drop_surface(s);
        }
    }

    fn unbind(&self) -> Option<Surface> {
        self.device.borrow().unbind_surface_from_context(&mut self.context.borrow_mut()).ok().flatten()
    }

    fn framebuffer(&self) -> u32 {
        let info = self.device.borrow().context_surface_info(&self.context.borrow());
        info.ok().flatten().and_then(|i| i.framebuffer_object).map_or(0, |f| f.0.into())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let left: Vec<Surface> = self.spares.borrow_mut().drain(..).chain(self.unbind()).collect();
        left.into_iter().for_each(|s| self.drop_surface(s));
        let _ = self.device.borrow().destroy_context(&mut self.context.borrow_mut());
        // SAFETY: a documented call; the page is gone from the window after it.
        unsafe {
            let none: *mut AnyObject = ptr::null_mut();
            let _: () = msg_send![&self.remote, setLayer: none];
            let _: () = msg_send![class(c"CATransaction"), flush];
        }
    }
}

impl RenderingContext for Screen {
    fn prepare_for_rendering(&self) {
        self.gleam.bind_framebuffer(gleam::gl::FRAMEBUFFER, self.framebuffer());
    }

    fn read_to_image(&self, r: DeviceIntRect) -> Option<RgbaImage> {
        self.prepare_for_rendering();
        let (w, h) = (r.width(), r.height());
        let y = self.size.get().height as i32 - r.min.y - h;
        let raw = self.gleam.read_pixels(r.min.x, y, w, h, gleam::gl::RGBA, gleam::gl::UNSIGNED_BYTE);
        let row = w as usize * 4;
        let up: Vec<u8> = raw.chunks_exact(row).rev().flatten().copied().collect();
        RgbaImage::from_raw(w as u32, h as u32, up)
    }

    fn size(&self) -> PhysicalSize<u32> {
        self.size.get()
    }

    fn resize(&self, size: PhysicalSize<u32>) {
        if size == self.size.get() || size.width == 0 || size.height == 0 {
            return;
        }
        self.size.set(size);
        let old: Vec<Surface> = self.spares.borrow_mut().drain(..).chain(self.unbind()).collect();
        old.into_iter().for_each(|s| self.drop_surface(s));
        match self.fresh() {
            Ok(s) => self.bind(s),
            Err(e) => eprintln!("could not resize: {e:?}"),
        }
    }

    fn present(&self) {
        self.gleam.flush();
        let Some(done) = self.unbind() else { return };
        let image = self.device.borrow().native_surface(&done).0;
        let (size, scale) = (self.size.get(), self.scale.get());
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(f64::from(size.width) / scale, f64::from(size.height) / scale));
        // SAFETY: documented layer calls; the image is kept by the layer.
        unsafe {
            let t = class(c"CATransaction");
            let _: () = msg_send![t, begin];
            let _: () = msg_send![t, setDisableActions: true];
            let holder: *mut AnyObject = msg_send![&self.layer, superlayer];
            let _: () = msg_send![holder, setFrame: frame];
            // Drawings start at the bottom here, and layers at the top.
            let middle = NSPoint::new(frame.size.width / 2.0, frame.size.height / 2.0);
            let _: () = msg_send![&self.layer, setBounds: frame];
            let _: () = msg_send![&self.layer, setPosition: middle];
            let upright = NSString::from_str("transform.scale.y");
            let _: () = msg_send![&self.layer, setValue: &*NSNumber::new_f64(-1.0), forKeyPath: &*upright];
            let _: () = msg_send![&self.layer, setContentsScale: scale];
            let image: *const AnyObject = ptr::from_ref(&*image).cast();
            let _: () = msg_send![&self.layer, setContents: image];
            let _: () = msg_send![t, commit];
            let _: () = msg_send![t, flush];
        }
        let mut spares = self.spares.borrow_mut();
        spares.push_back(done);
        let next = if spares.len() > SPARES { spares.pop_front() } else { None };
        drop(spares);
        if let Some(s) = next.map_or_else(|| self.fresh().ok(), Some) {
            self.bind(s);
        }
    }

    fn make_current(&self) -> Result<(), Error> {
        self.device.borrow().make_context_current(&self.context.borrow())
    }

    fn gleam_gl_api(&self) -> Rc<dyn gleam::gl::Gl> {
        self.gleam.clone()
    }

    fn glow_gl_api(&self) -> Arc<glow::Context> {
        self.glow.clone()
    }

    fn create_texture(&self, s: Surface) -> Option<(SurfaceTexture, u32, Size2D<i32>)> {
        let device = self.device.borrow();
        let size = device.surface_info(&s).size;
        let t = device.create_surface_texture(&mut self.context.borrow_mut(), s).ok()?;
        let name = device.surface_texture_object(&t).map_or(0, |t| t.0.get());
        Some((t, name, size))
    }

    fn destroy_texture(&self, t: SurfaceTexture) -> Option<Surface> {
        self.device.borrow().destroy_surface_texture(&mut self.context.borrow_mut(), t).ok()
    }

    fn connection(&self) -> Option<Connection> {
        Some(self.device.borrow().connection())
    }

    fn adapter(&self) -> Option<Adapter> {
        Some(self.device.borrow().adapter())
    }
}
