use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::rc::Rc;

use glam::{Mat3, Vec2};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    ffi, Capability, GlesError, GlesFrame, GlesRenderer, GlesTexture, Uniform, UniformDesc,
    UniformName, UniformType,
};
use smithay::backend::renderer::utils::{CommitCounter, OpaqueRegions};
use smithay::backend::renderer::DebugFlags;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size};

use super::renderer::AsGlesFrame;
use super::resources::Resources;
use super::shaders::{ProgramType, Shaders};
use crate::backend::tty::{TtyFrame, TtyRenderer, TtyRendererError};

/// Renders a shader with optional texture input, on the primary GPU.
#[derive(Debug, Clone)]
pub struct ShaderRenderElement {
    program: ProgramRef,
    id: Id,
    commit_counter: CommitCounter,
    area: Rectangle<f64, Logical>,
    opaque_regions: Vec<Rectangle<f64, Logical>>,
    // Should only be used for visual improvements, i.e. corner radius anti-aliasing.
    scale: f32,
    alpha: f32,
    additional_uniforms: Rc<[Uniform<'static>]>,
    textures: HashMap<String, GlesTexture>,
    kind: Kind,
}

/// The program an element draws with: one of the context's shared programs, looked up at
/// draw, or a program the element holds for as long as it lives.
#[derive(Debug, Clone)]
enum ProgramRef {
    Shared(ProgramType),
    Bound(ShaderProgram),
}

#[derive(Debug, Clone)]
pub struct ShaderProgram(Rc<ShaderProgramInner>);

#[derive(Debug)]
struct ShaderProgramInner {
    normal: ShaderProgramInternal,
    debug: RefCell<DebugLink>,
    /// What the program draws, for the log when its debug link fails.
    label: String,
    /// The deletion queue of the GL context the two programs belong to.
    retire: RetireQueue,
}

/// The link compiled with `DEBUG_FLAGS`, which draws only under debug flags.
#[derive(Debug)]
enum DebugLink {
    /// Issued with the normal link. Its status is read when debug flags first draw with it,
    /// so preparing a program never waits for it.
    Issued(ffi::types::GLuint, LinkInputs),
    Ready {
        link: ShaderProgramInternal,
        uniform_tint: ffi::types::GLint,
    },
    /// It failed at first use and was retired: the program draws with its normal link.
    Failed,
}

/// The uniforms and samplers whose locations a finished link is asked for.
#[derive(Debug, Default)]
struct LinkInputs {
    uniforms: Vec<(String, UniformType)>,
    textures: Vec<String>,
}

impl Drop for ShaderProgramInner {
    /// The last release queues the handles on the owning context. No context needs to be
    /// current here; the owner deletes them when it next drains its queue.
    fn drop(&mut self) {
        let debug = match self.debug.get_mut() {
            DebugLink::Issued(program, _) => Some(*program),
            DebugLink::Ready { link, .. } => Some(link.program),
            DebugLink::Failed => None,
        };
        self.retire
            .0
            .borrow_mut()
            .extend(std::iter::once(self.normal.program).chain(debug));
    }
}

/// GL program handles waiting to be deleted on the GL context that owns them. The queue
/// lives in that context's user data, so a handle is only ever deleted on its own context,
/// and a context that is gone takes its queue with it.
#[derive(Debug, Clone, Default)]
pub struct RetireQueue(Rc<RefCell<Vec<ffi::types::GLuint>>>);

impl RetireQueue {
    /// The queue of `renderer`'s GL context.
    pub fn of(renderer: &GlesRenderer) -> Self {
        renderer
            .egl_context()
            .user_data()
            .get_or_insert(RetireQueue::default)
            .clone()
    }

    /// Deletes the queued programs, with `renderer`'s context current.
    pub fn drain(renderer: &mut GlesRenderer) {
        let handles = std::mem::take(&mut *Self::of(renderer).0.borrow_mut());
        if handles.is_empty() {
            return;
        }
        let deleted = renderer.with_context(move |gl| unsafe {
            for handle in handles {
                gl.DeleteProgram(handle);
            }
        });
        if let Err(err) = deleted {
            warn!("error deleting retired shader programs: {err:?}");
        }
    }

    /// The handles waiting for deletion.
    #[cfg(test)]
    pub(crate) fn pending(&self) -> Vec<ffi::types::GLuint> {
        self.0.borrow().clone()
    }
}

#[derive(Debug)]
struct ShaderProgramInternal {
    program: ffi::types::GLuint,
    uniform_tex_matrix: ffi::types::GLint,
    uniform_matrix: ffi::types::GLint,
    uniform_size: ffi::types::GLint,
    uniform_scale: ffi::types::GLint,
    uniform_alpha: ffi::types::GLint,
    attrib_vert: ffi::types::GLint,
    attrib_vert_position: ffi::types::GLint,
    additional_uniforms: HashMap<String, UniformDesc>,
    texture_uniforms: HashMap<String, ffi::types::GLint>,
}

impl PartialEq for ShaderProgram {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// `GL_KHR_parallel_shader_compile`: whether the driver has finished a compile or a link.
const COMPLETION_STATUS_KHR: ffi::types::GLenum = 0x91B1;

/// How many driver threads compile and link where a context can do so in the background.
const COMPILER_THREADS: ffi::types::GLuint = 4;

/// Marks a context whose driver was given compiler threads, in the context's user data.
#[derive(Debug, Clone, Copy)]
struct CompilesInBackground;

/// Whether a link issued on `renderer` is asked for its completion: only where
/// `enable_background_compiles` turned compiler threads on. On any other context the
/// driver's default decides when a link runs, so a link there counts as complete at once
/// and `IssuedProgram::finish` does the waiting.
pub(crate) fn asks_for_completion(renderer: &mut GlesRenderer) -> bool {
    renderer
        .egl_context()
        .user_data()
        .get::<CompilesInBackground>()
        .is_some()
}

/// Lets `renderer`'s driver compile and link on its own threads, where it can, and says
/// whether it could: issuing a program then returns before the work is done, and
/// `IssuedProgram::is_complete` says when it is.
pub fn enable_background_compiles(renderer: &mut GlesRenderer) -> bool {
    let set = renderer.with_context(|gl| unsafe {
        let extensions = gl.GetString(ffi::EXTENSIONS);
        let reports = !extensions.is_null()
            && CStr::from_ptr(extensions.cast())
                .to_string_lossy()
                .split(' ')
                .any(|extension| extension == "GL_KHR_parallel_shader_compile");
        if !reports {
            return false;
        }
        let set = smithay::backend::egl::get_proc_address("glMaxShaderCompilerThreadsKHR");
        if set.is_null() {
            return false;
        }
        let set: extern "system" fn(ffi::types::GLuint) = std::mem::transmute(set);
        set(COMPILER_THREADS);
        true
    });
    let on = matches!(set, Ok(true));
    if on {
        renderer
            .egl_context()
            .user_data()
            .insert_if_missing(|| CompilesInBackground);
    } else {
        debug!("the driver compiles shader programs on the calling thread");
    }
    on
}

/// Makes the compile and link calls of one program and reads no status, so a driver with
/// compiler threads returns before the work is done.
unsafe fn issue_link(
    gl: &ffi::Gles2,
    vert: &str,
    frag: &str,
) -> Result<ffi::types::GLuint, GlesError> {
    let program = gl.CreateProgram();
    for (kind, text) in [(ffi::VERTEX_SHADER, vert), (ffi::FRAGMENT_SHADER, frag)] {
        let shader = gl.CreateShader(kind);
        if shader == 0 {
            gl.DeleteProgram(program);
            return Err(GlesError::CreateShaderObject);
        }
        gl.ShaderSource(shader, 1, &text.as_ptr().cast(), &(text.len() as i32));
        gl.CompileShader(shader);
        gl.AttachShader(program, shader);
        // Only flagged while attached: `finish_link` reads its status, then detaches it.
        gl.DeleteShader(shader);
    }
    gl.LinkProgram(program);
    Ok(program)
}

/// The driver's messages for a shader or a program, read by `read` into a buffer of `len`.
unsafe fn info_log(
    len: ffi::types::GLint,
    read: impl FnOnce(ffi::types::GLsizei, *mut ffi::types::GLsizei, *mut ffi::types::GLchar),
) -> String {
    let mut log = vec![0u8; len.max(0) as usize];
    let mut written = 0;
    read(len.max(0), &mut written, log.as_mut_ptr().cast());
    log.truncate(written.max(0) as usize);
    String::from_utf8_lossy(&log).into_owned()
}

/// Reads an issued link's status, which waits for the driver to finish it, and detaches its
/// shaders. A failure logs the driver's messages; the program stays its owner's to delete.
unsafe fn finish_link(gl: &ffi::Gles2, program: ffi::types::GLuint) -> Result<(), GlesError> {
    let mut linked = ffi::FALSE as i32;
    gl.GetProgramiv(program, ffi::LINK_STATUS, &mut linked);
    let mut result = Ok(());
    if linked == ffi::FALSE as i32 {
        result = Err(GlesError::ProgramLinkError);
        let mut len = 0;
        gl.GetProgramiv(program, ffi::INFO_LOG_LENGTH, &mut len);
        let log = info_log(len, |len, written, log| {
            gl.GetProgramInfoLog(program, len, written, log)
        });
        warn!("[GL] {log}");
    }

    let mut shaders = [0; 2];
    let mut attached = 0;
    gl.GetAttachedShaders(program, 2, &mut attached, shaders.as_mut_ptr());
    for shader in &shaders[..attached.clamp(0, 2) as usize] {
        let mut compiled = ffi::FALSE as i32;
        gl.GetShaderiv(*shader, ffi::COMPILE_STATUS, &mut compiled);
        if compiled == ffi::FALSE as i32 {
            result = Err(GlesError::ShaderCompileError);
            let mut len = 0;
            gl.GetShaderiv(*shader, ffi::INFO_LOG_LENGTH, &mut len);
            let log = info_log(len, |len, written, log| {
                gl.GetShaderInfoLog(*shader, len, written, log)
            });
            warn!("[GL] {log}");
        }
        gl.DetachShader(program, *shader);
    }
    result
}

/// The locations a draw needs from the finished link `program`.
unsafe fn link_locations(
    gl: &ffi::Gles2,
    program: ffi::types::GLuint,
    inputs: &LinkInputs,
) -> ShaderProgramInternal {
    let location = |name: &str| {
        let name = CString::new(name.as_bytes()).expect("Interior null in name");
        gl.GetUniformLocation(program, name.as_ptr())
    };
    ShaderProgramInternal {
        program,
        uniform_matrix: location("matrix"),
        uniform_tex_matrix: location("tex_matrix"),
        uniform_size: location("niri_size"),
        uniform_scale: location("niri_scale"),
        uniform_alpha: location("niri_alpha"),
        attrib_vert: gl.GetAttribLocation(program, c"vert".as_ptr()),
        attrib_vert_position: gl.GetAttribLocation(program, c"vert_position".as_ptr()),
        additional_uniforms: inputs
            .uniforms
            .iter()
            .map(|(name, type_)| {
                let desc = UniformDesc {
                    location: location(name),
                    type_: *type_,
                };
                (name.clone(), desc)
            })
            .collect(),
        texture_uniforms: inputs
            .textures
            .iter()
            .map(|name| (name.clone(), location(name)))
            .collect(),
    }
}

/// A program whose compile and link calls are made and whose status nobody has read. Dropping
/// it retires both links on their context.
#[derive(Debug)]
pub struct IssuedProgram {
    /// The normal and the debug link, until `finish` hands them on.
    links: Option<(ffi::types::GLuint, ffi::types::GLuint)>,
    inputs: LinkInputs,
    label: String,
    /// Whether the context turned compiler threads on. Without that a link counts as
    /// complete once issued, and `finish` waits for it.
    asks_completion: bool,
    retire: RetireQueue,
}

impl Drop for IssuedProgram {
    fn drop(&mut self) {
        if let Some((normal, debug)) = self.links.take() {
            self.retire.0.borrow_mut().extend([normal, debug]);
        }
    }
}

impl IssuedProgram {
    /// Whether the driver has finished the normal link, so that `finish` will not wait.
    pub fn is_complete(&self, renderer: &mut GlesRenderer) -> bool {
        let Some((normal, _)) = self.links else {
            return true;
        };
        if !self.asks_completion {
            return true;
        }
        renderer
            .with_context(|gl| unsafe {
                let mut complete = ffi::FALSE as i32;
                gl.GetProgramiv(normal, COMPLETION_STATUS_KHR, &mut complete);
                complete != ffi::FALSE as i32
            })
            .unwrap_or(true)
    }

    /// Reads the normal link's status and locations, waiting for the driver if it is still
    /// at work. The debug link stays issued until debug flags first draw with the program.
    pub fn finish(mut self, renderer: &mut GlesRenderer) -> Result<ShaderProgram, GlesError> {
        let (normal, debug) = self.links.expect("the links are present until finish");
        let inputs = &self.inputs;
        let normal = renderer.with_context(|gl| unsafe {
            finish_link(gl, normal)?;
            Ok::<_, GlesError>(link_locations(gl, normal, inputs))
        })??;
        self.links = None;
        Ok(ShaderProgram(Rc::new(ShaderProgramInner {
            normal,
            debug: RefCell::new(DebugLink::Issued(debug, std::mem::take(&mut self.inputs))),
            label: std::mem::take(&mut self.label),
            retire: self.retire.clone(),
        })))
    }
}

#[cfg(test)]
thread_local! {
    /// Debug links that failed at first use on this thread.
    static DEBUG_FAULTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many debug links failed at first use on this thread so far.
#[cfg(test)]
pub(crate) fn debug_faults() -> usize {
    DEBUG_FAULTS.get()
}

impl ShaderProgram {
    /// Makes the compile and link calls for `src` and its debug twin on `renderer`'s
    /// context, without waiting for either. `label` names the program in the log.
    pub fn issue(
        renderer: &mut GlesRenderer,
        src: &str,
        additional_uniforms: &[UniformName<'_>],
        texture_uniforms: &[&str],
        label: String,
    ) -> Result<IssuedProgram, GlesError> {
        let retire = RetireQueue::of(renderer);
        let asks_completion = asks_for_completion(renderer);
        let vert = include_str!("shaders/texture.vert");
        let links = renderer.with_context(|gl| unsafe {
            let normal = issue_link(gl, vert, &format!("#version 100\n{src}"))?;
            let debug = format!("#version 100\n#define DEBUG_FLAGS\n{src}");
            match issue_link(gl, vert, &debug) {
                Ok(debug) => Ok((normal, debug)),
                Err(err) => {
                    gl.DeleteProgram(normal);
                    Err(err)
                }
            }
        })??;
        Ok(IssuedProgram {
            links: Some(links),
            inputs: LinkInputs {
                uniforms: additional_uniforms
                    .iter()
                    .map(|uniform| (uniform.name.clone().into_owned(), uniform.type_))
                    .collect(),
                textures: texture_uniforms.iter().map(ToString::to_string).collect(),
            },
            label,
            asks_completion,
            retire,
        })
    }

    /// Compiles `src` and its debug twin and waits for both: a program that either link of
    /// fails is no program.
    pub fn compile(
        renderer: &mut GlesRenderer,
        src: &str,
        additional_uniforms: &[UniformName<'_>],
        texture_uniforms: &[&str],
    ) -> Result<Self, GlesError> {
        let issued = Self::issue(
            renderer,
            src,
            additional_uniforms,
            texture_uniforms,
            String::new(),
        )?;
        let program = issued.finish(renderer)?;
        renderer.with_context(|gl| unsafe { program.finish_debug(gl) })??;
        Ok(program)
    }

    /// Reads the debug link's status and locations if nobody has yet. A link that failed is
    /// retired, and from then on the program draws with its normal link under debug flags.
    unsafe fn finish_debug(&self, gl: &ffi::Gles2) -> Result<(), GlesError> {
        let mut debug = self.0.debug.borrow_mut();
        let DebugLink::Issued(program, inputs) = &*debug else {
            return Ok(());
        };
        let program = *program;
        let finished = finish_link(gl, program).map(|()| DebugLink::Ready {
            link: link_locations(gl, program, inputs),
            uniform_tint: gl.GetUniformLocation(program, c"niri_tint".as_ptr()),
        });
        match finished {
            Ok(ready) => {
                *debug = ready;
                Ok(())
            }
            Err(err) => {
                self.0.retire.0.borrow_mut().push(program);
                *debug = DebugLink::Failed;
                Err(err)
            }
        }
    }

    /// A program with the GL handles `normal` and `debug` and no uniforms: what a
    /// substituted compiler hands out.
    #[cfg(test)]
    pub(crate) fn fake(
        normal: ffi::types::GLuint,
        debug: ffi::types::GLuint,
        retire: RetireQueue,
    ) -> Self {
        let internal = |program| ShaderProgramInternal {
            program,
            uniform_tex_matrix: -1,
            uniform_matrix: -1,
            uniform_size: -1,
            uniform_scale: -1,
            uniform_alpha: -1,
            attrib_vert: -1,
            attrib_vert_position: -1,
            additional_uniforms: HashMap::new(),
            texture_uniforms: HashMap::new(),
        };
        Self(Rc::new(ShaderProgramInner {
            normal: internal(normal),
            debug: RefCell::new(DebugLink::Ready {
                link: internal(debug),
                uniform_tint: -1,
            }),
            label: String::new(),
            retire,
        }))
    }

    /// The GL handles of the normal and the debug link; 0 for a debug link that failed.
    #[cfg(test)]
    pub(crate) fn handles(&self) -> (ffi::types::GLuint, ffi::types::GLuint) {
        let debug = match &*self.0.debug.borrow() {
            DebugLink::Issued(program, _) => *program,
            DebugLink::Ready { link, .. } => link.program,
            DebugLink::Failed => 0,
        };
        (self.0.normal.program, debug)
    }
}

impl ShaderRenderElement {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        program: ProgramType,
        size: Size<f64, Logical>,
        opaque_regions: Option<Vec<Rectangle<f64, Logical>>>,
        // Should only be used for visual improvements, i.e. corner radius anti-aliasing.
        scale: f32,
        alpha: f32,
        additional_uniforms: Rc<[Uniform<'static>]>,
        textures: HashMap<String, GlesTexture>,
        kind: Kind,
    ) -> Self {
        Self {
            program: ProgramRef::Shared(program),
            id: Id::new(),
            commit_counter: CommitCounter::default(),
            area: Rectangle::from_size(size),
            opaque_regions: opaque_regions.unwrap_or_default(),
            scale,
            alpha,
            additional_uniforms,
            textures,
            kind,
        }
    }

    /// An element that draws with `program` itself and keeps it alive, whatever the
    /// context's caches hold by the time it is drawn or released.
    #[allow(clippy::too_many_arguments)]
    pub fn bound(
        program: ShaderProgram,
        size: Size<f64, Logical>,
        opaque_regions: Option<Vec<Rectangle<f64, Logical>>>,
        scale: f32,
        alpha: f32,
        additional_uniforms: Rc<[Uniform<'static>]>,
        textures: HashMap<String, GlesTexture>,
        kind: Kind,
    ) -> Self {
        Self {
            program: ProgramRef::Bound(program),
            id: Id::new(),
            commit_counter: CommitCounter::default(),
            area: Rectangle::from_size(size),
            opaque_regions: opaque_regions.unwrap_or_default(),
            scale,
            alpha,
            additional_uniforms,
            textures,
            kind,
        }
    }

    pub fn empty(program: ProgramType, kind: Kind) -> Self {
        Self {
            program: ProgramRef::Shared(program),
            id: Id::new(),
            commit_counter: CommitCounter::default(),
            area: Rectangle::default(),
            opaque_regions: vec![],
            scale: 1.,
            alpha: 1.,
            additional_uniforms: Rc::new([]),
            textures: HashMap::new(),
            kind,
        }
    }

    pub fn damage_all(&mut self) {
        self.commit_counter.increment();
    }

    pub fn update(
        &mut self,
        size: Size<f64, Logical>,
        opaque_regions: Option<Vec<Rectangle<f64, Logical>>>,
        scale: f32,
        alpha: f32,
        uniforms: Rc<[Uniform<'static>]>,
        textures: HashMap<String, GlesTexture>,
    ) {
        self.area.size = size;
        self.opaque_regions = opaque_regions.unwrap_or_default();
        self.scale = scale;
        self.alpha = alpha;
        self.additional_uniforms = uniforms;
        self.textures = textures;

        self.commit_counter.increment();
    }

    pub fn with_location(mut self, location: Point<f64, Logical>) -> Self {
        self.area.loc = location;
        self
    }

    pub fn with_alpha(mut self, alpha: f32) -> Self {
        self.alpha = alpha;
        self
    }
}

impl Element for ShaderRenderElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit_counter
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(Size::from((1., 1.)))
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.area.to_physical_precise_round(scale)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.opaque_regions
            .iter()
            .map(|region| region.to_physical_precise_down(scale))
            .collect()
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        self.kind
    }
}

impl RenderElement<GlesRenderer> for ShaderRenderElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dest: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let _span = tracy_client::span!("ShaderRenderElement::draw");

        let frame = frame.as_gles_frame();

        let shader = match &self.program {
            ProgramRef::Shared(program) => Shaders::get_from_frame(frame).program(*program),
            ProgramRef::Bound(program) => Some(program.clone()),
        };
        let Some(shader) = shader else {
            return Ok(());
        };

        let Some(resources) = Resources::get(frame) else {
            return Ok(());
        };
        let mut resources = resources.borrow_mut();

        let supports_instancing = frame.capabilities().contains(&Capability::Instancing);

        // prepare the vertices
        resources.vertices.clear();
        if supports_instancing {
            resources.vertices.extend(damage.iter().flat_map(|rect| {
                let dest_size = dest.size;

                let rect_constrained_loc = rect
                    .loc
                    .constrain(Rectangle::from_extremities((0, 0), dest_size.to_point()));
                let rect_clamped_size = rect.size.clamp(
                    (0, 0),
                    (dest_size.to_point() - rect_constrained_loc).to_size(),
                );

                let rect = Rectangle::new(rect_constrained_loc, rect_clamped_size);
                [
                    rect.loc.x as f32,
                    rect.loc.y as f32,
                    rect.size.w as f32,
                    rect.size.h as f32,
                ]
            }));
        } else {
            resources.vertices.extend(damage.iter().flat_map(|rect| {
                let dest_size = dest.size;

                let rect_constrained_loc = rect
                    .loc
                    .constrain(Rectangle::from_extremities((0, 0), dest_size.to_point()));
                let rect_clamped_size = rect.size.clamp(
                    (0, 0),
                    (dest_size.to_point() - rect_constrained_loc).to_size(),
                );

                let rect = Rectangle::new(rect_constrained_loc, rect_clamped_size);
                // Add the 4 f32s per damage rectangle for each of the 6 vertices.
                (0..6).flat_map(move |_| {
                    [
                        rect.loc.x as f32,
                        rect.loc.y as f32,
                        rect.size.w as f32,
                        rect.size.h as f32,
                    ]
                })
            }));
        }

        if resources.vertices.is_empty() {
            return Ok(());
        }

        // dest position and scale
        let mut matrix = Mat3::from_translation(Vec2::new(dest.loc.x as f32, dest.loc.y as f32));

        let scale = src.size.to_f64() / dest.size.to_f64();
        let tex_matrix = Mat3::from_scale(Vec2::new(scale.x as f32, scale.y as f32));
        let tex_matrix =
            Mat3::from_translation(Vec2::new(src.loc.x as f32, src.loc.y as f32)) * tex_matrix;

        //apply output transformation
        matrix = Mat3::from_cols_array(frame.projection()) * matrix;

        let has_debug = !frame.debug_flags().is_empty();
        let has_tint = frame.debug_flags().contains(DebugFlags::TINT);

        // render
        let span_loc = smithay::gpu_span_location!("draw shader");
        frame.with_profiled_context(span_loc, move |gl| -> Result<(), GlesError> {
            // A debug link is finished when debug flags first draw with it. One that fails
            // is reported here, once, and the program draws with its normal link.
            if has_debug {
                if let Err(err) = unsafe { shader.finish_debug(gl) } {
                    warn!(
                        "the debug link of {} failed ({err}); it draws with its normal link",
                        shader.0.label
                    );
                    #[cfg(test)]
                    DEBUG_FAULTS.set(DEBUG_FAULTS.get() + 1);
                }
            }
            let debug = shader.0.debug.borrow();
            let (program, uniform_tint) = match &*debug {
                DebugLink::Ready { link, uniform_tint } if has_debug => (link, Some(*uniform_tint)),
                _ => (&shader.0.normal, None),
            };

            unsafe {
                for (i, texture) in self.textures.values().enumerate() {
                    gl.ActiveTexture(ffi::TEXTURE0 + i as u32);
                    gl.BindTexture(ffi::TEXTURE_2D, texture.tex_id());
                    gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
                    gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
                    gl.TexParameteri(
                        ffi::TEXTURE_2D,
                        ffi::TEXTURE_WRAP_S,
                        ffi::CLAMP_TO_BORDER as i32,
                    );
                    gl.TexParameteri(
                        ffi::TEXTURE_2D,
                        ffi::TEXTURE_WRAP_T,
                        ffi::CLAMP_TO_BORDER as i32,
                    );
                }

                gl.UseProgram(program.program);

                for (i, name) in self.textures.keys().enumerate() {
                    gl.Uniform1i(program.texture_uniforms[name], i as i32);
                }

                gl.UniformMatrix3fv(
                    program.uniform_matrix,
                    1,
                    ffi::FALSE,
                    matrix.as_ref().as_ptr(),
                );
                gl.UniformMatrix3fv(
                    program.uniform_tex_matrix,
                    1,
                    ffi::FALSE,
                    tex_matrix.as_ref().as_ptr(),
                );
                gl.Uniform2f(program.uniform_size, dest.size.w as f32, dest.size.h as f32);
                gl.Uniform1f(program.uniform_scale, self.scale);
                gl.Uniform1f(program.uniform_alpha, self.alpha);

                if let Some(uniform_tint) = uniform_tint {
                    gl.Uniform1f(uniform_tint, if has_tint { 1. } else { 0. });
                }

                for uniform in &*self.additional_uniforms {
                    let desc =
                        program
                            .additional_uniforms
                            .get(&*uniform.name)
                            .ok_or_else(|| {
                                GlesError::UnknownUniform(uniform.name.clone().into_owned())
                            })?;
                    uniform.value.set(gl, desc)?;
                }

                gl.EnableVertexAttribArray(program.attrib_vert as u32);
                gl.BindBuffer(ffi::ARRAY_BUFFER, resources.vbos[0]);
                gl.VertexAttribPointer(
                    program.attrib_vert as u32,
                    2,
                    ffi::FLOAT,
                    ffi::FALSE,
                    0,
                    std::ptr::null(),
                );

                // vert_position
                gl.EnableVertexAttribArray(program.attrib_vert_position as u32);
                gl.BindBuffer(ffi::ARRAY_BUFFER, resources.vbos[1]);
                gl.BufferData(
                    ffi::ARRAY_BUFFER,
                    (std::mem::size_of::<ffi::types::GLfloat>() * resources.vertices.len())
                        as isize,
                    resources.vertices.as_ptr() as *const _,
                    ffi::STREAM_DRAW,
                );

                gl.VertexAttribPointer(
                    program.attrib_vert_position as u32,
                    4,
                    ffi::FLOAT,
                    ffi::FALSE,
                    0,
                    std::ptr::null(),
                );

                let damage_len = damage.len() as i32;
                if supports_instancing {
                    gl.VertexAttribDivisor(program.attrib_vert as u32, 0);
                    gl.VertexAttribDivisor(program.attrib_vert_position as u32, 1);
                    gl.DrawArraysInstanced(ffi::TRIANGLE_STRIP, 0, 4, damage_len);
                } else {
                    // When we have more than 10 rectangles, draw them in batches of 10.
                    for i in 0..(damage_len - 1) / 10 {
                        gl.DrawArrays(ffi::TRIANGLES, 0, 6);

                        // Set damage pointer to the next 10 rectangles.
                        let offset =
                            (i + 1) as usize * 6 * 4 * std::mem::size_of::<ffi::types::GLfloat>();
                        gl.VertexAttribPointer(
                            program.attrib_vert_position as u32,
                            4,
                            ffi::FLOAT,
                            ffi::FALSE,
                            0,
                            offset as *const _,
                        );
                    }

                    // Draw the up to 10 remaining rectangles.
                    let count = ((damage_len - 1) % 10 + 1) * 6;
                    gl.DrawArrays(ffi::TRIANGLES, 0, count);
                }

                gl.BindBuffer(ffi::ARRAY_BUFFER, 0);
                gl.BindTexture(ffi::TEXTURE_2D, 0);
                gl.ActiveTexture(ffi::TEXTURE0);
                gl.BindTexture(ffi::TEXTURE_2D, 0);
                gl.DisableVertexAttribArray(program.attrib_vert as u32);
                gl.DisableVertexAttribArray(program.attrib_vert_position as u32);
            }

            Ok(())
        })??;

        Ok(())
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        // If scanout for things other than Wayland buffers is implemented, this will need to take
        // the target GPU into account.
        None
    }
}

impl<'render> RenderElement<TtyRenderer<'render>> for ShaderRenderElement {
    fn draw(
        &self,
        frame: &mut TtyFrame<'_, '_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), TtyRendererError<'render>> {
        let frame = frame.as_gles_frame();

        RenderElement::<GlesRenderer>::draw(self, frame, src, dst, damage, opaque_regions, cache)?;

        Ok(())
    }

    fn underlying_storage(
        &self,
        _renderer: &mut TtyRenderer<'render>,
    ) -> Option<UnderlyingStorage<'_>> {
        // If scanout for things other than Wayland buffers is implemented, this will need to take
        // the target GPU into account.
        None
    }
}
