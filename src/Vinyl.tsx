import { useEffect, useState, type ReactNode } from "react";
import { coverUrl } from "./api";
import Atmosphere from "./Atmosphere";
const RETURN_MS = 380;
/** Record that leaves its sleeve while playing. Song changes put it back first. */
export function Vinyl({
  id,
  cover,
  playing,
  still,
  className = "",
  children,
}: {
  id: string | null;
  cover: string | null;
  playing: boolean;
  still: boolean;
  className?: string;
  children: (cover: string | null) => ReactNode;
}) {
  const [shown, setShown] = useState({ id, cover });
  const changing = shown.id !== id;
  useEffect(() => {
    if (!changing) {
      setShown((last) => (last.cover === cover ? last : { id, cover }));
      return;
    }
    // Nothing to put away without a previous song or with motion disabled.
    const wait =
      still ||
      !shown.id ||
      !playing ||
      matchMedia("(prefers-reduced-motion: reduce)").matches
        ? 0
        : RETURN_MS;
    const timer = setTimeout(() => setShown({ id, cover }), wait);
    return () => clearTimeout(timer);
  }, [id, cover, changing, still]);
  return (
    <div
      className={`vinyl ${className} ${playing && id && !changing ? "vinyl-out" : ""}`}
    >
      {shown.id && (
        <div className="vinyl-disc" aria-hidden="true">
          <div className="vinyl-label">
            {shown.cover && (
              <img src={coverUrl(shown.cover)} alt="" draggable={false} />
            )}
          </div>
        </div>
      )}
      <div className="vinyl-sleeve">{children(shown.cover)}</div>
    </div>
  );
}
/** Oversized record tinted by the current cover, drawn without extra files. */
export function VinylBackdrop({
  cover,
  className,
}: {
  cover: string | null;
  className: string;
}) {
  return (
    <div className={`vinyl-backdrop ${className}`} aria-hidden="true">
      {cover && <Atmosphere className="vinyl-backdrop-color" cover={cover} />}
      <div className="vinyl-backdrop-disc">
        <div className="vinyl-label">
          {cover && <Atmosphere className="vinyl-label-color" cover={cover} />}
        </div>
      </div>
    </div>
  );
}
