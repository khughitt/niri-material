//! The backdrop grain pass (the `source` chain's noise,
//! `docs/materials/glass-optics.md#noise-placement`): one full-quad draw that grains
//! an output's sharp effect-buffer texture into a sibling texture, which the
//! blur, both prefilter pyramids and the direct sample then read.

use std::rc::Rc;

use anyhow::{ensure, Context as _};
use niri_config::{BackdropGrain, NoiseType, NOISE_LAYERS};
use smithay::backend::renderer::gles::{ffi, link_program, GlesRenderer, GlesTexture};
use smithay::backend::renderer::{ContextId, Renderer as _, Texture as _};
use smithay::gpu_span_location;

use crate::render_helpers::shaders::grain_source;

/// One `source` layer, as the pass needs it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrainLayer {
    pub amount: f32,
    pub kind: NoiseType,
    pub scale: f32,
    /// The seed slot (`NOISE_SEED_<slot>`), whatever the layer's place in
    /// the list.
    pub slot: u8,
}

/// The agreed `source` layers in the order they apply, each with its seed
/// slot. Equality over the whole array is the effect buffer's change
/// detection, so a changed order or seed is a change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrainOptions {
    pub layers: [Option<GrainLayer>; NOISE_LAYERS],
}

impl From<BackdropGrain> for GrainOptions {
    fn from(grain: BackdropGrain) -> Self {
        Self {
            layers: grain.layers.map(|layer| {
                layer.map(|layer| GrainLayer {
                    amount: layer.amount as f32,
                    kind: layer.kind,
                    scale: layer.scale as f32,
                    slot: layer.slot,
                })
            }),
        }
    }
}

impl GrainOptions {
    /// Amounts, kinds, scales and seed slots, one vec4 component per place
    /// in the list; an empty place is amount 0 and scale 1, which
    /// `noise_source` skips.
    pub fn uniforms(&self) -> [[f32; 4]; 4] {
        let mut out = [[0.; 4], [0.; 4], [1.; 4], [0.; 4]];
        for (k, layer) in self.layers.iter().enumerate() {
            if let Some(layer) = layer {
                out[0][k] = layer.amount;
                out[1][k] = layer.kind as u8 as f32;
                out[2][k] = layer.scale;
                out[3][k] = f32::from(layer.slot);
            }
        }
        out
    }

    /// One layer at scale 1 on seed slot 0, for tests.
    #[cfg(test)]
    pub(crate) fn one(amount: f32, kind: NoiseType) -> Self {
        let mut layers = [None; NOISE_LAYERS];
        layers[0] = Some(GrainLayer {
            amount,
            kind,
            scale: 1.,
            slot: 0,
        });
        Self { layers }
    }
}

#[derive(Debug, Clone)]
pub struct GrainProgram(Rc<GrainProgramInner>);

#[derive(Debug)]
struct GrainProgramInner {
    program: ffi::types::GLuint,
    uniform_tex: ffi::types::GLint,
    uniform_amount: ffi::types::GLint,
    uniform_kind: ffi::types::GLint,
    uniform_scale: ffi::types::GLint,
    uniform_slot: ffi::types::GLint,
    attrib_vert: ffi::types::GLint,
    context_id: ContextId<GlesTexture>,
}

impl GrainProgram {
    pub fn compile(renderer: &mut GlesRenderer) -> anyhow::Result<Self> {
        // The EGL share group owns one successful program. Buffers borrow
        // it, so reconnecting outputs cannot orphan per-buffer GL objects.
        // EGL frees the program with the owning context/share group; failed
        // compiles never enter this cache and remain retryable.
        if let Some(program) = renderer.egl_context().user_data().get::<Self>() {
            return Ok(program.clone());
        }
        let source = grain_source();
        let context_id = renderer.context_id();
        let program = renderer
            .with_context(move |gl| unsafe {
                let program = link_program(gl, include_str!("shaders/blur.vert"), &source)
                    .context("error compiling grain shader")?;
                Ok::<_, anyhow::Error>(Self(Rc::new(GrainProgramInner {
                    program,
                    uniform_tex: gl.GetUniformLocation(program, c"tex".as_ptr()),
                    uniform_amount: gl.GetUniformLocation(program, c"mat_noise".as_ptr()),
                    uniform_kind: gl.GetUniformLocation(program, c"mat_noise_type".as_ptr()),
                    uniform_scale: gl.GetUniformLocation(program, c"mat_noise_scale".as_ptr()),
                    uniform_slot: gl.GetUniformLocation(program, c"mat_noise_slot".as_ptr()),
                    attrib_vert: gl.GetAttribLocation(program, c"vert".as_ptr()),
                    context_id,
                })))
            })
            .context("error making GL context current")??;
        renderer
            .egl_context()
            .user_data()
            .insert_if_missing(|| program.clone());
        Ok(program)
    }

    /// The renderer context the program was linked in; a buffer drops the
    /// program when its renderer changes, as `Blur` does.
    pub fn context_id(&self) -> ContextId<GlesTexture> {
        self.0.context_id.clone()
    }

    /// Grains `source` into `target`, same size, one texel to one texel.
    pub fn render(
        &self,
        renderer: &mut GlesRenderer,
        source: &GlesTexture,
        target: &GlesTexture,
        options: GrainOptions,
    ) -> anyhow::Result<()> {
        let _span = tracy_client::span!("Grain::render");
        let size = target.size();
        ensure!(
            source.size() == size,
            "grain target size {size:?} differs from the source {:?}",
            source.size()
        );
        let p = &self.0;
        renderer.with_profiled_context(gpu_span_location!("Grain::render"), |gl| unsafe {
            while gl.GetError() != ffi::NO_ERROR {}
            gl.Disable(ffi::BLEND);
            gl.Disable(ffi::SCISSOR_TEST);
            gl.ActiveTexture(ffi::TEXTURE0);

            let mut fbo = 0;
            gl.GenFramebuffers(1, &mut fbo);
            let result = (|| -> anyhow::Result<()> {
                gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, fbo);
                gl.FramebufferTexture2D(
                    ffi::DRAW_FRAMEBUFFER,
                    ffi::COLOR_ATTACHMENT0,
                    ffi::TEXTURE_2D,
                    target.tex_id(),
                    0,
                );
                let status = gl.CheckFramebufferStatus(ffi::DRAW_FRAMEBUFFER);
                ensure!(
                    status == ffi::FRAMEBUFFER_COMPLETE,
                    "grain framebuffer incomplete: {status:#x}"
                );
                gl.Viewport(0, 0, size.w, size.h);

                gl.UseProgram(p.program);
                gl.Uniform1i(p.uniform_tex, 0);
                let [amount, kind, scale, slot] = options.uniforms();
                gl.Uniform4f(p.uniform_amount, amount[0], amount[1], amount[2], amount[3]);
                gl.Uniform4f(p.uniform_kind, kind[0], kind[1], kind[2], kind[3]);
                gl.Uniform4f(p.uniform_scale, scale[0], scale[1], scale[2], scale[3]);
                gl.Uniform4f(p.uniform_slot, slot[0], slot[1], slot[2], slot[3]);

                let vertices: [f32; 12] =
                    [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0];
                gl.EnableVertexAttribArray(p.attrib_vert as u32);
                gl.BindBuffer(ffi::ARRAY_BUFFER, 0);
                gl.VertexAttribPointer(
                    p.attrib_vert as u32,
                    2,
                    ffi::FLOAT,
                    ffi::FALSE,
                    0,
                    vertices.as_ptr().cast(),
                );

                gl.BindTexture(ffi::TEXTURE_2D, source.tex_id());
                // One texel in, one texel out: no filtering.
                gl.TexParameteri(
                    ffi::TEXTURE_2D,
                    ffi::TEXTURE_MIN_FILTER,
                    ffi::NEAREST as i32,
                );
                gl.TexParameteri(
                    ffi::TEXTURE_2D,
                    ffi::TEXTURE_MAG_FILTER,
                    ffi::NEAREST as i32,
                );
                gl.TexParameteri(
                    ffi::TEXTURE_2D,
                    ffi::TEXTURE_WRAP_S,
                    ffi::CLAMP_TO_EDGE as i32,
                );
                gl.TexParameteri(
                    ffi::TEXTURE_2D,
                    ffi::TEXTURE_WRAP_T,
                    ffi::CLAMP_TO_EDGE as i32,
                );

                gl.DrawArrays(ffi::TRIANGLES, 0, 6);
                let error = gl.GetError();
                ensure!(
                    error == ffi::NO_ERROR,
                    "grain draw failed: GL error {error:#x}"
                );
                Ok(())
            })();
            gl.DisableVertexAttribArray(p.attrib_vert as u32);
            gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, 0);
            gl.DeleteFramebuffers(1, &fbo);
            gl.UseProgram(0);
            let cleanup_error = gl.GetError();
            // Consume every error from a failed pass before the normal frame
            // renders its sharp-source fallback in this same GL context.
            while gl.GetError() != ffi::NO_ERROR {}
            if result.is_ok() {
                ensure!(
                    cleanup_error == ffi::NO_ERROR,
                    "grain cleanup failed: GL error {cleanup_error:#x}"
                );
            }
            result
        })??;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::egl::native::EGLSurfacelessDisplay;
    use smithay::backend::egl::{EGLContext, EGLDisplay};
    use smithay::backend::renderer::Offscreen as _;

    use super::*;

    pub(crate) fn with_renderer<T>(test: impl FnOnce(&mut GlesRenderer) -> T) -> T {
        let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.unwrap();
        let context = EGLContext::new(&display).unwrap();
        let mut renderer = unsafe { GlesRenderer::new(context) }.unwrap();
        test(&mut renderer)
    }

    pub(crate) fn delete_program(renderer: &mut GlesRenderer, program: &GrainProgram) {
        renderer
            .with_context(|gl| unsafe {
                gl.UseProgram(0);
                gl.DeleteProgram(program.0.program);
            })
            .unwrap();
    }

    #[test]
    fn grain_rejects_an_incomplete_framebuffer_and_releases_it() {
        with_renderer(|renderer| {
            let program = GrainProgram::compile(renderer).unwrap();
            let source: GlesTexture = renderer
                .create_buffer(Fourcc::Abgr8888, (8, 8).into())
                .unwrap();
            let target: GlesTexture = renderer
                .create_buffer(Fourcc::Abgr8888, (8, 8).into())
                .unwrap();
            renderer
                .with_context(|gl| unsafe {
                    gl.DeleteTextures(1, &target.tex_id());
                })
                .unwrap();
            let result = program.render(
                renderer,
                &source,
                &target,
                GrainOptions::one(0.3, NoiseType::Fine),
            );
            assert!(
                result.is_err(),
                "an invalid attachment must not be cached as clean"
            );
            renderer
                .with_context(|gl| unsafe {
                    let mut bound = -1;
                    gl.GetIntegerv(ffi::DRAW_FRAMEBUFFER_BINDING, &mut bound);
                    assert_eq!(bound, 0, "failure releases its framebuffer");
                    assert_eq!(
                        gl.GetError(),
                        ffi::NO_ERROR,
                        "failure consumes its GL error before the fallback frame"
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn grain_propagates_a_draw_error() {
        with_renderer(|renderer| {
            let program = GrainProgram::compile(renderer).unwrap();
            let source: GlesTexture = renderer
                .create_buffer(Fourcc::Abgr8888, (8, 8).into())
                .unwrap();
            let target: GlesTexture = renderer
                .create_buffer(Fourcc::Abgr8888, (8, 8).into())
                .unwrap();
            delete_program(renderer, &program);
            assert!(
                program
                    .render(
                        renderer,
                        &source,
                        &target,
                        GrainOptions::one(0.3, NoiseType::Fine)
                    )
                    .is_err(),
                "a failed GL draw must reach the sharp-source fallback"
            );
        });
    }

    #[test]
    fn grain_program_is_owned_by_its_context_after_buffer_references_drop() {
        with_renderer(|renderer| {
            let original = GrainProgram::compile(renderer).unwrap();
            let id = original.0.program;
            let context_id = original.context_id();
            drop(original);
            let again = GrainProgram::compile(renderer).unwrap();
            assert_eq!(
                again.0.program, id,
                "output reconnection reuses its context's program"
            );
            let context =
                EGLContext::new_shared(renderer.egl_context().display(), renderer.egl_context())
                    .unwrap();
            let mut replacement = unsafe { GlesRenderer::new(context) }.unwrap();
            let shared = GrainProgram::compile(&mut replacement).unwrap();
            assert_eq!(shared.context_id(), context_id);
            assert_eq!(
                shared.0.program, id,
                "shared renderer replacement keeps the context owner"
            );
        });
        with_renderer(|renderer| {
            let program = GrainProgram::compile(renderer).unwrap();
            assert_eq!(
                program.context_id(),
                renderer.context_id(),
                "a fresh context owns its own program"
            );
        });
    }
    fn layer(amount: f64, kind: NoiseType, scale: f64, slot: u8) -> niri_config::BackdropLayer {
        niri_config::BackdropLayer {
            amount,
            kind,
            scale,
            slot,
        }
    }

    #[test]
    fn options_pack_backdrop_layers_in_order_with_neutral_empty_slots() {
        let grain = niri_config::BackdropGrain {
            layers: [
                Some(layer(0.3, NoiseType::Fine, 1., 0)),
                Some(layer(0.1, NoiseType::White, 4., 1)),
                None,
                None,
            ],
        };
        assert_eq!(
            GrainOptions::from(grain).uniforms(),
            [
                [0.3, 0.1, 0., 0.],
                [1., 0., 0., 0.],
                [1., 4., 1., 1.],
                [0., 1., 0., 0.]
            ]
        );
    }

    #[test]
    fn colour_chain_source_slots_upload_in_list_order_with_their_seeds() {
        // Slot 3 first, then slot 1: the place in the list and the seed slot
        // are independent.
        let grain = niri_config::BackdropGrain {
            layers: [
                Some(layer(0.3, NoiseType::Fine, 1., 3)),
                Some(layer(0.1, NoiseType::White, 4., 1)),
                None,
                None,
            ],
        };
        let options = GrainOptions::from(grain);
        assert_eq!(
            options.uniforms(),
            [
                [0.3, 0.1, 0., 0.],
                [1., 0., 0., 0.],
                [1., 4., 1., 1.],
                [3., 1., 0., 0.]
            ]
        );
        // The same layers on other seeds, or in the other order, are other
        // options: the effect buffer regrains.
        let reseeded = GrainOptions::from(niri_config::BackdropGrain {
            layers: [
                Some(layer(0.3, NoiseType::Fine, 1., 0)),
                Some(layer(0.1, NoiseType::White, 4., 1)),
                None,
                None,
            ],
        });
        let reordered = GrainOptions::from(niri_config::BackdropGrain {
            layers: [
                Some(layer(0.1, NoiseType::White, 4., 1)),
                Some(layer(0.3, NoiseType::Fine, 1., 3)),
                None,
                None,
            ],
        });
        assert_ne!(options, reseeded);
        assert_ne!(options, reordered);
        assert_eq!(options, GrainOptions::from(grain));
    }

    /// The grain pass over a mid-grey 16 x 16 texture, as RGBA bytes.
    fn grained(renderer: &mut GlesRenderer, options: GrainOptions) -> Vec<u8> {
        use smithay::backend::renderer::{Bind as _, ExportMem as _, ImportMem as _};
        use smithay::utils::Rectangle;

        let size = smithay::utils::Size::from((16, 16));
        let grey = [128u8, 128, 128, 255].repeat(16 * 16);
        let source = renderer
            .import_memory(&grey, Fourcc::Abgr8888, size, false)
            .unwrap();
        let mut target: GlesTexture = renderer.create_buffer(Fourcc::Abgr8888, size).unwrap();
        let program = GrainProgram::compile(renderer).unwrap();
        program.render(renderer, &source, &target, options).unwrap();
        let framebuffer = renderer.bind(&mut target).unwrap();
        let mapping = renderer
            .copy_framebuffer(&framebuffer, Rectangle::from_size(size), Fourcc::Abgr8888)
            .unwrap();
        drop(framebuffer);
        renderer.map_texture(&mapping).unwrap().to_vec()
    }

    fn at(place: usize, slot: u8) -> GrainOptions {
        let mut layers = [None; NOISE_LAYERS];
        layers[place] = Some(GrainLayer {
            amount: 0.3,
            kind: NoiseType::White,
            scale: 1.,
            slot,
        });
        GrainOptions { layers }
    }

    #[test]
    fn colour_chain_source_slots_seed_by_slot_not_by_place() {
        with_renderer(|renderer| {
            let first_on_three = grained(renderer, at(0, 3));
            let grey = [128u8, 128, 128, 255].repeat(16 * 16);
            assert_ne!(first_on_three, grey, "the pass grains");
            // The v1 list seeded its fourth layer with seed 3: the same
            // pattern now comes from slot 3 at any place.
            assert_eq!(first_on_three, grained(renderer, at(3, 3)));
            // Another slot is another pattern, at the same place.
            for slot in 0..3 {
                assert_ne!(
                    first_on_three,
                    grained(renderer, at(0, slot)),
                    "slot {slot}"
                );
            }
            assert_eq!(grained(renderer, at(0, 0)), grained(renderer, at(2, 0)));
        });
        // Seed k is `NOISE_SEED_k`, shared with the material program's slots.
        let source = grain_source();
        for (below, seed) in [("0.5", 0), ("1.5", 1), ("2.5", 2)] {
            assert!(source.contains(&format!(
                "if (slot < {below})\n        return NOISE_SEED_{seed};"
            )));
        }
        assert!(source.contains("    return NOISE_SEED_3;\n}"));
    }

    #[test]
    fn options_differ_when_any_slot_differs() {
        let mut a = GrainOptions::one(0.3, NoiseType::Fine);
        let b = a;
        assert_eq!(a, b);
        a.layers[1] = Some(GrainLayer {
            amount: 0.1,
            kind: NoiseType::White,
            scale: 4.,
            slot: 1,
        });
        assert_ne!(a, b);
    }
}
