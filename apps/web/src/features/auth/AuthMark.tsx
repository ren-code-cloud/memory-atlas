/** Brand mark shared by the auth screens. Decorative only. */
export function AuthMark({ size = 26 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 26 26"
      aria-hidden="true"
      focusable="false"
    >
      <g stroke="currentColor" strokeWidth="1.4" fill="none">
        <path d="M13 5.5 5 19h16z" strokeLinejoin="round" opacity="0.45" />
        <circle cx="13" cy="5.5" r="2.4" fill="var(--color-accent)" stroke="none" />
        <circle cx="5" cy="19" r="2.2" fill="currentColor" stroke="none" />
        <circle cx="21" cy="19" r="2.2" fill="currentColor" stroke="none" />
      </g>
    </svg>
  );
}
