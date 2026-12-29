use core::ops::Range;
use wgpu::{
    BindGroup, Buffer, BufferSlice, Color, IndexFormat, QuerySet, RenderBundleEncoder, RenderPass,
    RenderPipeline,
};

const INDEXED: u64 = 20;
const PLAIN: u64 = 16;

pub(super) enum Recorder<'a> {
    Pass(RenderPass<'a>),
    Bundle {
        encoder: RenderBundleEncoder<'a>,
        missed: bool,
    },
}

impl<'a> Recorder<'a> {
    fn miss(&mut self) -> Option<&mut RenderPass<'a>> {
        match self {
            Recorder::Pass(pass) => Some(pass),
            Recorder::Bundle { missed, .. } => {
                *missed = true;
                None
            }
        }
    }

    pub(super) fn pass(&mut self) -> Option<&mut RenderPass<'a>> {
        match self {
            Recorder::Pass(pass) => Some(pass),
            Recorder::Bundle { .. } => None,
        }
    }

    pub(super) fn missed(&self) -> bool {
        matches!(self, Recorder::Bundle { missed: true, .. })
    }

    pub(super) fn set_pipeline(&mut self, pipeline: &'a RenderPipeline) {
        match self {
            Recorder::Pass(pass) => pass.set_pipeline(pipeline),
            Recorder::Bundle { encoder, .. } => encoder.set_pipeline(pipeline),
        }
    }

    pub(super) fn set_bind_group(&mut self, index: u32, bind_group: &'a BindGroup, offsets: &[u32]) {
        match self {
            Recorder::Pass(pass) => pass.set_bind_group(index, bind_group, offsets),
            Recorder::Bundle { encoder, .. } => encoder.set_bind_group(index, bind_group, offsets),
        }
    }

    pub(super) fn set_vertex_buffer(&mut self, slot: u32, slice: BufferSlice<'a>) {
        match self {
            Recorder::Pass(pass) => pass.set_vertex_buffer(slot, slice),
            Recorder::Bundle { encoder, .. } => encoder.set_vertex_buffer(slot, slice),
        }
    }

    pub(super) fn set_index_buffer(&mut self, slice: BufferSlice<'a>, format: IndexFormat) {
        match self {
            Recorder::Pass(pass) => pass.set_index_buffer(slice, format),
            Recorder::Bundle { encoder, .. } => encoder.set_index_buffer(slice, format),
        }
    }

    pub(super) fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) {
        match self {
            Recorder::Pass(pass) => pass.draw(vertices, instances),
            Recorder::Bundle { encoder, .. } => encoder.draw(vertices, instances),
        }
    }

    pub(super) fn draw_indexed(&mut self, indices: Range<u32>, base_vertex: i32, instances: Range<u32>) {
        match self {
            Recorder::Pass(pass) => pass.draw_indexed(indices, base_vertex, instances),
            Recorder::Bundle { encoder, .. } => encoder.draw_indexed(indices, base_vertex, instances),
        }
    }

    pub(super) fn draw_indirect(&mut self, buffer: &'a Buffer, offset: u64) {
        match self {
            Recorder::Pass(pass) => pass.draw_indirect(buffer, offset),
            Recorder::Bundle { encoder, .. } => encoder.draw_indirect(buffer, offset),
        }
    }

    pub(super) fn draw_indexed_indirect(&mut self, buffer: &'a Buffer, offset: u64) {
        match self {
            Recorder::Pass(pass) => pass.draw_indexed_indirect(buffer, offset),
            Recorder::Bundle { encoder, .. } => encoder.draw_indexed_indirect(buffer, offset),
        }
    }

    pub(super) fn multi_draw_indirect(&mut self, buffer: &'a Buffer, offset: u64, count: u32) {
        match self {
            Recorder::Pass(pass) => pass.multi_draw_indirect(buffer, offset, count),
            Recorder::Bundle { encoder, .. } => {
                for n in 0..u64::from(count) {
                    encoder.draw_indirect(buffer, offset + n * PLAIN);
                }
            }
        }
    }

    pub(super) fn multi_draw_indexed_indirect(&mut self, buffer: &'a Buffer, offset: u64, count: u32) {
        match self {
            Recorder::Pass(pass) => pass.multi_draw_indexed_indirect(buffer, offset, count),
            Recorder::Bundle { encoder, .. } => {
                for n in 0..u64::from(count) {
                    encoder.draw_indexed_indirect(buffer, offset + n * INDEXED);
                }
            }
        }
    }

    pub(super) fn multi_draw_indirect_count(
        &mut self,
        buffer: &'a Buffer,
        offset: u64,
        count_buffer: &'a Buffer,
        count_offset: u64,
        max_count: u32,
    ) {
        if let Some(pass) = self.miss() {
            pass.multi_draw_indirect_count(buffer, offset, count_buffer, count_offset, max_count);
        }
    }

    pub(super) fn multi_draw_indexed_indirect_count(
        &mut self,
        buffer: &'a Buffer,
        offset: u64,
        count_buffer: &'a Buffer,
        count_offset: u64,
        max_count: u32,
    ) {
        if let Some(pass) = self.miss() {
            pass.multi_draw_indexed_indirect_count(buffer, offset, count_buffer, count_offset, max_count);
        }
    }

    pub(super) fn draw_mesh_tasks(&mut self, x: u32, y: u32, z: u32) {
        if let Some(pass) = self.miss() {
            pass.draw_mesh_tasks(x, y, z);
        }
    }

    pub(super) fn draw_mesh_tasks_indirect(&mut self, buffer: &Buffer, offset: u64) {
        if let Some(pass) = self.miss() {
            pass.draw_mesh_tasks_indirect(buffer, offset);
        }
    }

    pub(super) fn multi_draw_mesh_tasks_indirect(&mut self, buffer: &Buffer, offset: u64, count: u32) {
        if let Some(pass) = self.miss() {
            pass.multi_draw_mesh_tasks_indirect(buffer, offset, count);
        }
    }

    pub(super) fn multi_draw_mesh_tasks_indirect_count(
        &mut self,
        buffer: &Buffer,
        offset: u64,
        count_buffer: &Buffer,
        count_offset: u64,
        max_count: u32,
    ) {
        if let Some(pass) = self.miss() {
            pass.multi_draw_mesh_tasks_indirect_count(buffer, offset, count_buffer, count_offset, max_count);
        }
    }

    pub(super) fn set_immediates(&mut self, offset: u32, data: &[u8]) {
        match self {
            Recorder::Pass(pass) => pass.set_immediates(offset, data),
            Recorder::Bundle { encoder, .. } => encoder.set_immediates(offset, data),
        }
    }

    pub(super) fn set_stencil_reference(&mut self, reference: u32) {
        if let Some(pass) = self.miss() {
            pass.set_stencil_reference(reference);
        }
    }

    pub(super) fn set_scissor_rect(&mut self, x: u32, y: u32, width: u32, height: u32) {
        if let Some(pass) = self.miss() {
            pass.set_scissor_rect(x, y, width, height);
        }
    }

    pub(super) fn set_viewport(&mut self, x: f32, y: f32, w: f32, h: f32, min_depth: f32, max_depth: f32) {
        if let Some(pass) = self.miss() {
            pass.set_viewport(x, y, w, h, min_depth, max_depth);
        }
    }

    pub(super) fn set_blend_constant(&mut self, color: Color) {
        if let Some(pass) = self.miss() {
            pass.set_blend_constant(color);
        }
    }

    pub(super) fn insert_debug_marker(&mut self, label: &str) {
        if let Some(pass) = self.pass() {
            pass.insert_debug_marker(label);
        }
    }

    pub(super) fn push_debug_group(&mut self, label: &str) {
        if let Some(pass) = self.pass() {
            pass.push_debug_group(label);
        }
    }

    pub(super) fn pop_debug_group(&mut self) {
        if let Some(pass) = self.pass() {
            pass.pop_debug_group();
        }
    }

    pub(super) fn write_timestamp(&mut self, query_set: &QuerySet, index: u32) {
        if let Some(pass) = self.miss() {
            pass.write_timestamp(query_set, index);
        }
    }

    pub(super) fn begin_pipeline_statistics_query(&mut self, query_set: &QuerySet, index: u32) {
        if let Some(pass) = self.miss() {
            pass.begin_pipeline_statistics_query(query_set, index);
        }
    }

    pub(super) fn end_pipeline_statistics_query(&mut self) {
        if let Some(pass) = self.miss() {
            pass.end_pipeline_statistics_query();
        }
    }
}
