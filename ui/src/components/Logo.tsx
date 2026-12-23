import { useBrand, type BrandLook } from "@/lib/brand";
import { cn } from "@/lib/utils";

/** The brand's logo, else its first letter; without a brand the "M" mark the
 * site uses. */
export function Logo({ className, look }: { className?: string; look?: BrandLook }) {
  const page = useBrand();
  const { logo, branded, name } = look ?? page;
  if (logo) return <img src={logo} alt="" className={cn("size-6 shrink-0 object-contain", className)} />;
  if (branded) {
    const letter = [...name].find((c) => /[\p{L}\p{N}]/u.test(c));
    if (!letter) return null;
    return (
      <span
        aria-hidden="true"
        className={cn("@container grid size-6 shrink-0 place-items-center rounded-[22%] bg-primary font-bold text-primary-foreground", className)}
      >
        <span className="text-[55cqw] leading-none">{[...letter.toUpperCase()][0]}</span>
      </span>
    );
  }
  return (
    <svg viewBox="0 0 32 32" className={cn("size-6 shrink-0", className)} aria-hidden="true">
      <rect width="32" height="32" rx="7" className="fill-primary" />
      <path
        d="M9 22V10l7 7 7-7v12"
        fill="none"
        className="stroke-primary-foreground"
        strokeWidth="3"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}
