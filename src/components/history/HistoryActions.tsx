import { useRef, useEffect, useState, type ReactNode } from "react";
import { Ellipsis } from "lucide-react";
import { Button } from "../ui/button";

export function HistoryActions({
  label,
  children,
}: {
  label: string;
  children: (close: () => void) => ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const containerRef = useRef<HTMLDivElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    const closeOnOutsidePointer = (event: PointerEvent) => {
      if (!containerRef.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", closeOnOutsidePointer);
    return () => document.removeEventListener("pointerdown", closeOnOutsidePointer);
  }, [open]);

  const close = () => {
    setOpen(false);
    buttonRef.current?.focus();
  };

  return (
    <div
      ref={containerRef}
      className="relative"
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
      }}
      onKeyDown={(event) => {
        if (open && event.key === "Escape") {
          event.stopPropagation();
          close();
        }
      }}
    >
      <Button ref={buttonRef} type="button" variant="ghost" size="icon" className="h-8 w-8" title={label}
        aria-label={label} aria-expanded={open} onClick={() => setOpen(!open)}>
        <Ellipsis size={17} />
      </Button>
      {open && (
        // WebKit blurs the trigger before a menu button gets its click.
        <div className="history-actions-popover" onMouseDown={(event) => event.preventDefault()}>
          {children(close)}
        </div>
      )}
    </div>
  );
}
