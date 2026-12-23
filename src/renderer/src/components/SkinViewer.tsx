import { useEffect, useMemo, useRef, useState } from "react";
import type { SkinVariant } from "../../../shared/skins";

type Vec3 = [number, number, number];
interface Box {
  /** Texture corner of the box. */
  uv: [number, number];
  size: Vec3;
  center: Vec3;
  /** Outer layers are slightly larger than the body. */
  grow?: number;
}

function loadImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("無法載入圖片"));
    image.src = url;
  });
}

/** Converts old 64×32 skins, whose left limbs mirror the right ones. */
async function modernSkin(url: string): Promise<string> {
  const image = await loadImage(url);
  if (image.height !== 32) return url;
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 64;
  const context = canvas.getContext("2d")!;
  context.drawImage(image, 0, 0);
  // An old hat layer without transparency means "no hat".
  const hat = context.getImageData(32, 0, 32, 16).data;
  if (hat.every((value, index) => index % 4 !== 3 || value === 255)) {
    context.clearRect(32, 0, 32, 16);
  }
  const mirror = (
    [x, y, w, h]: [number, number, number, number],
    toX: number,
    toY: number,
  ): void => {
    context.save();
    context.translate(toX + w, toY);
    context.scale(-1, 1);
    context.drawImage(image, x, y, w, h, 0, 0, w, h);
    context.restore();
  };
  for (const [x, toX] of [
    [0, 16],
    [40, 32],
  ]) {
    mirror([x + 4, 16, 4, 4], toX + 4, 48);
    mirror([x + 8, 16, 4, 4], toX + 8, 48);
    mirror([x, 20, 4, 12], toX + 8, 52);
    mirror([x + 4, 20, 4, 12], toX + 4, 52);
    mirror([x + 8, 20, 4, 12], toX, 52);
    mirror([x + 12, 20, 4, 12], toX + 12, 52);
  }
  return canvas.toDataURL();
}

/** Body parts in pixels: x to the right, y down from the top of the head. */
function body(variant: SkinVariant): Box[] {
  const arm = variant === "slim" ? 3 : 4;
  const limb: Vec3 = [4, 12, 4];
  const part = (
    size: Vec3,
    center: Vec3,
    inner: [number, number],
    outer: [number, number],
    grow = 0.5,
  ): Box[] => [
    { uv: inner, size, center },
    { uv: outer, size, center, grow },
  ];
  return [
    ...part([8, 8, 8], [0, 4, 0], [0, 0], [32, 0], 1),
    ...part([8, 12, 4], [0, 14, 0], [16, 16], [16, 32]),
    ...part([arm, 12, 4], [-4 - arm / 2, 14, 0], [40, 16], [40, 32]),
    ...part([arm, 12, 4], [4 + arm / 2, 14, 0], [32, 48], [48, 48]),
    ...part(limb, [-2, 26, 0], [0, 16], [0, 32]),
    ...part(limb, [2, 26, 0], [16, 48], [0, 48]),
  ];
}

function BoxView({
  box,
  image,
  textureHeight,
  scale,
  transform = "",
}: {
  box: Box;
  image: string;
  textureHeight: number;
  scale: number;
  transform?: string;
}): React.JSX.Element {
  const [w, h, d] = box.size;
  const [u, v] = box.uv;
  const [x, y, z] = box.center.map((value) => value * scale);
  const face = (
    key: string,
    [fu, fv, fw, fh]: [number, number, number, number],
    rotate: string,
    depth: number,
  ): React.JSX.Element => (
    <i
      key={key}
      style={{
        width: fw * scale,
        height: fh * scale,
        marginLeft: (-fw * scale) / 2,
        marginTop: (-fh * scale) / 2,
        backgroundImage: `url("${image}")`,
        backgroundSize: `${64 * scale}px ${textureHeight * scale}px`,
        backgroundPosition: `${-fu * scale}px ${-fv * scale}px`,
        transform: `${rotate} translateZ(${(depth * scale) / 2}px)${key === "bottom" ? " scaleY(-1)" : ""}`,
      }}
    />
  );
  const grow = box.grow ?? 0;
  return (
    <b
      style={{
        transform: `translate3d(${x}px, ${y}px, ${z}px) ${transform} scale3d(${1 + grow / w}, ${1 + grow / h}, ${1 + grow / d})`,
      }}
    >
      {face("front", [u + d, v + d, w, h], "", d)}
      {face("back", [u + 2 * d + w, v + d, w, h], "rotateY(180deg)", d)}
      {face("right", [u, v + d, d, h], "rotateY(-90deg)", w)}
      {face("left", [u + d + w, v + d, d, h], "rotateY(90deg)", w)}
      {face("top", [u + d, v, w, d], "rotateX(90deg)", h)}
      {face("bottom", [u + d + w, v, w, d], "rotateX(-90deg)", h)}
    </b>
  );
}

const cape: Box = { uv: [0, 0], size: [10, 16, 1], center: [0, 16, -3.6] };

/** Player model that turns when dragged (or with the arrow keys). */
export default function SkinViewer({
  image,
  capeImage,
  variant,
  scale = 9,
}: {
  image?: string;
  capeImage?: string;
  variant: SkinVariant;
  scale?: number;
}): React.JSX.Element {
  const [skin, setSkin] = useState<string>();
  const [angle, setAngle] = useState({ x: -8, y: 28 });
  const drag = useRef<{ x: number; y: number } | undefined>(undefined);

  useEffect(() => {
    let active = true;
    setSkin(undefined);
    if (image) {
      void modernSkin(image)
        .then((value) => active && setSkin(value))
        .catch(() => undefined);
    }
    return () => {
      active = false;
    };
  }, [image]);

  const turn = (x: number, y: number): void =>
    setAngle((value) => ({
      x: Math.max(-60, Math.min(60, value.x + x)),
      y: value.y + y,
    }));
  const boxes = useMemo(() => body(variant), [variant]);

  return (
    <div
      className="skin-viewer"
      role="img"
      aria-label="造型 3D 預覽，拖曳或按方向鍵可以旋轉"
      tabIndex={0}
      style={{ height: 38 * scale, perspective: 110 * scale }}
      onPointerDown={(event) => {
        event.currentTarget.setPointerCapture(event.pointerId);
        drag.current = { x: event.clientX, y: event.clientY };
      }}
      onPointerMove={(event) => {
        if (!drag.current) return;
        turn(
          (drag.current.y - event.clientY) * 0.4,
          (event.clientX - drag.current.x) * 0.6,
        );
        drag.current = { x: event.clientX, y: event.clientY };
      }}
      onPointerUp={() => (drag.current = undefined)}
      onPointerCancel={() => (drag.current = undefined)}
      onKeyDown={(event) => {
        const step = { ArrowLeft: -15, ArrowRight: 15 }[event.key];
        if (step) turn(0, step);
      }}
    >
      {skin && (
        <div
          className="skin-model"
          style={{
            transform: `rotateX(${angle.x}deg) rotateY(${angle.y}deg) translateY(${-16 * scale}px)`,
          }}
        >
          {boxes.map((box, index) => (
            <BoxView
              key={index}
              box={box}
              image={skin}
              textureHeight={64}
              scale={scale}
            />
          ))}
          {capeImage && (
            <BoxView
              box={cape}
              image={capeImage}
              textureHeight={32}
              scale={scale}
              transform="rotateX(-6deg) rotateY(180deg)"
            />
          )}
        </div>
      )}
    </div>
  );
}

/** Flat front view for lists. */
export function SkinFront({
  image,
  variant,
}: {
  image?: string;
  variant: SkinVariant;
}): React.JSX.Element {
  const canvas = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const context = canvas.current?.getContext("2d");
    if (!context) return;
    context.clearRect(0, 0, 16, 32);
    if (!image) return;
    let active = true;
    void modernSkin(image)
      .then(loadImage)
      .then((skin) => {
        if (!active) return;
        for (const { uv, size, center } of body(variant)) {
          const [w, h, d] = size;
          context.drawImage(
            skin,
            uv[0] + d,
            uv[1] + d,
            w,
            h,
            8 + center[0] - w / 2,
            center[1] - h / 2,
            w,
            h,
          );
        }
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [image, variant]);
  return (
    <canvas
      ref={canvas}
      className="skin-front"
      width={16}
      height={32}
      aria-hidden
    />
  );
}

/** Outer side of a cape. */
export function CapeImage({ image }: { image?: string }): React.JSX.Element {
  return (
    <span
      className="cape-image"
      style={image ? { backgroundImage: `url("${image}")` } : undefined}
    />
  );
}
