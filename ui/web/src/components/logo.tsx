export const LOGO_VIEW_BOX = "300 420 1400 1210";

/** The drawing of `assets/logo.svg`, in its own coordinates, `LOGO_VIEW_BOX`. */
export function LogoArt({ emberClassName }: { emberClassName?: string }) {
  return (
    <>
      <path fill="#c4572e" d="M380 970A620 500 0 0 1 1620 970V1420H380Z" />
      <path
        fill="#f28c28"
        d="M680 1150A320 280 0 0 1 1320 1150V1420H680Z"
        className={emberClassName}
      />
      <g fill="#f6ebdd">
        <ellipse cx="800" cy="1330" rx="90" ry="70" />
        <ellipse cx="1000" cy="1330" rx="90" ry="70" />
        <ellipse cx="1200" cy="1330" rx="90" ry="70" />
      </g>
      <rect x="350" y="1410" width="1300" height="120" rx="24" className="logo-base" />
    </>
  );
}

export function Logo() {
  return (
    <svg width="28" height="24" viewBox={LOGO_VIEW_BOX} aria-hidden="true">
      <LogoArt />
    </svg>
  );
}
