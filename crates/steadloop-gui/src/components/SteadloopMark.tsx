interface SteadloopMarkProps {
  size?: number;
  variant?: "color" | "mono";
  className?: string;
}

/** Flat vector Steadloop orbital continuity mark for UI chrome and small-scale surfaces. */
export function SteadloopMark({
  size = 20,
  variant = "color",
  className,
}: SteadloopMarkProps) {
  const isMono = variant === "mono";
  const iris = isMono ? "currentColor" : "#818CF8";
  const teal = isMono ? "currentColor" : "#2DD4BF";
  const core = isMono ? "currentColor" : "var(--text-primary, #F8FAFC)";

  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 64 64"
      fill="none"
      className={className}
      aria-hidden="true"
    >
      <ellipse
        cx="32"
        cy="32"
        rx="22"
        ry="11"
        transform="rotate(-32 32 32)"
        stroke={iris}
        strokeWidth="5.5"
        strokeOpacity={isMono ? 1 : 0.92}
      />
      <ellipse
        cx="32"
        cy="32"
        rx="22"
        ry="11"
        transform="rotate(32 32 32)"
        stroke={teal}
        strokeWidth="5.5"
        strokeOpacity={isMono ? 1 : 0.92}
      />
      <circle cx="32" cy="32" r="5" fill={core} />
    </svg>
  );
}
