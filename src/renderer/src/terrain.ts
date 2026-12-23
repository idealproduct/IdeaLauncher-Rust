// WebGL renderer for the 3D terrain that crates/idea-core/src/worldmap/mesh.rs
// builds. Coordinates are relative to `origin`, which keeps them small enough
// for 32-bit floats anywhere in a world.

export interface Camera {
  /** Point the camera turns around, in blocks. */
  target: [number, number, number];
  /** Radians; 0 looks north. */
  yaw: number;
  /** Radians above the horizon. */
  pitch: number;
  distance: number;
}

interface Tile {
  x: number;
  z: number;
  array: WebGLVertexArrayObject;
  buffer: WebGLBuffer;
  solid: number;
  translucent: number;
}

const VERTEX = `#version 300 es
layout(location=0) in vec3 position;
layout(location=1) in vec2 uv;
layout(location=2) in float layer;
layout(location=3) in vec4 color;
uniform mat4 matrix;
uniform vec3 offset;
uniform vec3 eye;
out vec3 texel;
out vec3 tint;
void main() {
  vec3 point = position / 16.0 + offset;
  gl_Position = matrix * vec4(point, 1.0);
  if (color.a < 0.998) {
    // Overlays such as grass edges lie on another face: draw them in front.
    vec4 near = matrix * vec4(mix(point, eye, 0.0008), 1.0);
    gl_Position.z = near.z / near.w * gl_Position.w;
  }
  texel = vec3(uv / 16.0, layer);
  tint = color.rgb;
}`;

const FRAGMENT = `#version 300 es
precision mediump float;
precision mediump sampler2DArray;
uniform sampler2DArray textures;
uniform bool translucent;
in highp vec3 texel;
in vec3 tint;
out vec4 result;
void main() {
  vec4 color = texture(textures, texel);
  if (translucent) {
    result = vec4(color.rgb * tint, max(color.a, 0.35));
  } else {
    if (color.a < 0.4) discard;
    result = vec4(color.rgb * tint, 1.0);
  }
}`;

const VERTEX_BYTES = 16;
const TEXTURE_BYTES = 16 * 16 * 4;
export const TILE_BLOCKS = 64;

/** Column-major `projection * view`. */
function cameraMatrix(
  eye: number[],
  target: number[],
  aspect: number,
  near: number,
  far: number,
): Float32Array {
  const normalize = (v: number[]): number[] => {
    const length = Math.hypot(...v) || 1;
    return v.map((value) => value / length);
  };
  const cross = (a: number[], b: number[]): number[] => [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
  const dot = (a: number[], b: number[]): number =>
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
  const back = normalize(eye.map((value, i) => value - target[i]));
  const right = normalize(cross([0, 1, 0], back));
  const up = cross(back, right);
  const f = 1 / Math.tan(Math.PI / 7);
  const [sx, sy] = [f / aspect, f];
  const depth = (far + near) / (near - far);
  const shift = (2 * far * near) / (near - far);
  const move = [-dot(right, eye), -dot(up, eye), -dot(back, eye)];
  const result = new Float32Array(16);
  for (let i = 0; i < 4; i++) {
    const [r, u, b] =
      i < 3 ? [right[i], up[i], back[i]] : [move[0], move[1], move[2]];
    result[i * 4] = r * sx;
    result[i * 4 + 1] = u * sy;
    result[i * 4 + 2] = b * depth + (i === 3 ? shift : 0);
    result[i * 4 + 3] = -b;
  }
  return result;
}

export function cameraEye({
  target,
  yaw,
  pitch,
  distance,
}: Camera): [number, number, number] {
  const flat = Math.cos(pitch) * distance;
  return [
    target[0] + Math.sin(yaw) * flat,
    target[1] + Math.sin(pitch) * distance,
    target[2] + Math.cos(yaw) * flat,
  ];
}

export class TerrainRenderer {
  private gl: WebGL2RenderingContext;
  private program: WebGLProgram;
  private indices: WebGLBuffer;
  private indexed = 0;
  private texture: WebGLTexture;
  private capacity: number;
  /** Texture number → layer. */
  private layers = new Map<number, number>();
  private staleMipmaps = false;
  private tiles = new Map<string, Tile>();
  private uniform: Record<
    "matrix" | "offset" | "eye" | "translucent",
    WebGLUniformLocation | null
  >;
  /** Bytes of geometry on the graphics card. */
  size = 0;

  constructor(private canvas: HTMLCanvasElement) {
    const gl = canvas.getContext("webgl2", { alpha: false, antialias: true });
    if (!gl) throw new Error("這台電腦的顯示環境不支援 3D 檢視");
    this.gl = gl;
    const compile = (kind: number, source: string): WebGLShader => {
      const shader = gl.createShader(kind)!;
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      return shader;
    };
    this.program = gl.createProgram()!;
    gl.attachShader(this.program, compile(gl.VERTEX_SHADER, VERTEX));
    gl.attachShader(this.program, compile(gl.FRAGMENT_SHADER, FRAGMENT));
    gl.linkProgram(this.program);
    if (
      !gl.getProgramParameter(this.program, gl.LINK_STATUS) &&
      !gl.isContextLost()
    ) {
      throw new Error(
        `無法啟動 3D 檢視：${gl.getProgramInfoLog(this.program) ?? ""}`,
      );
    }
    this.uniform = {
      matrix: gl.getUniformLocation(this.program, "matrix"),
      offset: gl.getUniformLocation(this.program, "offset"),
      eye: gl.getUniformLocation(this.program, "eye"),
      translucent: gl.getUniformLocation(this.program, "translucent"),
    };
    this.indices = gl.createBuffer()!;
    this.capacity = Math.min(gl.getParameter(gl.MAX_ARRAY_TEXTURE_LAYERS), 2048);
    this.texture = gl.createTexture()!;
    gl.bindTexture(gl.TEXTURE_2D_ARRAY, this.texture);
    gl.texStorage3D(gl.TEXTURE_2D_ARRAY, 5, gl.RGBA8, 16, 16, this.capacity);
    gl.texParameteri(gl.TEXTURE_2D_ARRAY, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(
      gl.TEXTURE_2D_ARRAY,
      gl.TEXTURE_MIN_FILTER,
      gl.NEAREST_MIPMAP_LINEAR,
    );
  }

  missingTextures(mesh: ArrayBuffer): number[] {
    const [, , count] = new Uint32Array(mesh, 0, 3);
    return [...new Uint16Array(mesh, 12, count)].filter(
      (id) => !this.layers.has(id),
    );
  }

  addTextures(ids: number[], pixels: ArrayBuffer): void {
    const { gl } = this;
    gl.bindTexture(gl.TEXTURE_2D_ARRAY, this.texture);
    ids.forEach((id, index) => {
      if (this.layers.has(id)) return;
      const layer = this.layers.size;
      // More textures than the card can hold: reuse the first one.
      this.layers.set(id, layer < this.capacity ? layer : 0);
      if (layer >= this.capacity) return;
      gl.texSubImage3D(
        gl.TEXTURE_2D_ARRAY,
        0,
        0,
        0,
        layer,
        16,
        16,
        1,
        gl.RGBA,
        gl.UNSIGNED_BYTE,
        new Uint8Array(pixels, index * TEXTURE_BYTES, TEXTURE_BYTES),
      );
    });
    this.staleMipmaps = true;
  }

  /** `x` and `z` count tiles; the textures must have been added before. */
  addTile(x: number, z: number, mesh: ArrayBuffer): void {
    const { gl } = this;
    const [solid, translucent, textures] = new Uint32Array(mesh, 0, 3);
    const quads = solid + translucent;
    if (!quads) return;
    const start = Math.ceil((12 + textures * 2) / 4) * 4;
    const numbers = new Uint16Array(mesh, start);
    for (let at = 5; at < numbers.length; at += VERTEX_BYTES / 2) {
      numbers[at] = this.layers.get(numbers[at]) ?? 0;
    }
    const array = gl.createVertexArray()!;
    const buffer = gl.createBuffer()!;
    gl.bindVertexArray(array);
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Uint8Array(mesh, start), gl.STATIC_DRAW);
    const attribute = (
      index: number,
      size: number,
      kind: number,
      normalized: boolean,
      offset: number,
    ): void => {
      gl.enableVertexAttribArray(index);
      gl.vertexAttribPointer(index, size, kind, normalized, VERTEX_BYTES, offset);
    };
    attribute(0, 3, gl.SHORT, false, 0);
    attribute(1, 2, gl.SHORT, false, 6);
    attribute(2, 1, gl.UNSIGNED_SHORT, false, 10);
    attribute(3, 4, gl.UNSIGNED_BYTE, true, 12);
    gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, this.indices);
    if (quads > this.indexed) {
      this.indexed = Math.ceil(quads * 1.5);
      const list = new Uint32Array(this.indexed * 6);
      for (let quad = 0; quad < this.indexed; quad++) {
        const v = quad * 4;
        list.set([v, v + 1, v + 2, v, v + 2, v + 3], quad * 6);
      }
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, list, gl.STATIC_DRAW);
    }
    gl.bindVertexArray(null);
    this.removeTile(`${x},${z}`);
    this.tiles.set(`${x},${z}`, { x, z, array, buffer, solid, translucent });
    this.size += quads * 4 * VERTEX_BYTES;
  }

  private removeTile(key: string): void {
    const tile = this.tiles.get(key);
    if (!tile) return;
    this.gl.deleteVertexArray(tile.array);
    this.gl.deleteBuffer(tile.buffer);
    this.size -= (tile.solid + tile.translucent) * 4 * VERTEX_BYTES;
    this.tiles.delete(key);
  }

  clear(): void {
    for (const key of [...this.tiles.keys()]) this.removeTile(key);
  }

  render(camera: Camera): void {
    const { gl, canvas } = this;
    const origin = [
      Math.round(camera.target[0]),
      0,
      Math.round(camera.target[2]),
    ];
    const local = (point: number[]): number[] =>
      point.map((value, i) => value - origin[i]);
    const eye = local(cameraEye(camera));
    const near = Math.max(0.2, camera.distance / 400);
    gl.viewport(0, 0, canvas.width, canvas.height);
    gl.clearColor(0.53, 0.7, 0.87, 1);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.useProgram(this.program);
    gl.bindTexture(gl.TEXTURE_2D_ARRAY, this.texture);
    if (this.staleMipmaps) {
      gl.generateMipmap(gl.TEXTURE_2D_ARRAY);
      this.staleMipmaps = false;
    }
    gl.uniformMatrix4fv(
      this.uniform.matrix,
      false,
      cameraMatrix(
        eye,
        local(camera.target),
        canvas.width / Math.max(1, canvas.height),
        near,
        camera.distance + 2500,
      ),
    );
    gl.uniform3fv(this.uniform.eye, eye);
    gl.enable(gl.DEPTH_TEST);
    gl.depthFunc(gl.LEQUAL);
    gl.enable(gl.CULL_FACE);
    const place = (tile: Tile): void => {
      gl.uniform3f(
        this.uniform.offset,
        tile.x * TILE_BLOCKS - origin[0],
        0,
        tile.z * TILE_BLOCKS - origin[2],
      );
      gl.bindVertexArray(tile.array);
    };
    gl.uniform1i(this.uniform.translucent, 0);
    for (const tile of this.tiles.values()) {
      if (!tile.solid) continue;
      place(tile);
      gl.drawElements(gl.TRIANGLES, tile.solid * 6, gl.UNSIGNED_INT, 0);
    }
    // Water and glass go on top, the farthest tiles first.
    gl.uniform1i(this.uniform.translucent, 1);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    gl.depthMask(false);
    const far = (tile: Tile): number =>
      Math.hypot(
        (tile.x + 0.5) * TILE_BLOCKS - origin[0] - eye[0],
        (tile.z + 0.5) * TILE_BLOCKS - origin[2] - eye[2],
      );
    for (const tile of [...this.tiles.values()].sort((a, b) => far(b) - far(a))) {
      if (!tile.translucent) continue;
      place(tile);
      gl.drawElements(
        gl.TRIANGLES,
        tile.translucent * 6,
        gl.UNSIGNED_INT,
        tile.solid * 24,
      );
    }
    gl.depthMask(true);
    gl.disable(gl.BLEND);
    gl.bindVertexArray(null);
  }

  dispose(): void {
    this.clear();
    this.gl.deleteTexture(this.texture);
    this.gl.deleteBuffer(this.indices);
    this.gl.deleteProgram(this.program);
  }
}
