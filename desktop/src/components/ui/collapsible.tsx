import { Collapsible as CollapsiblePrimitive } from "@base-ui/react/collapsible";
import type { VariantProps } from "class-variance-authority";
import { cn } from "cn";
import type * as React from "react";
import { buttonVariants } from "./button";

function Collapsible({ ...props }: React.ComponentProps<typeof CollapsiblePrimitive.Root>) {
  return <CollapsiblePrimitive.Root data-slot="collapsible" {...props} />;
}

function CollapsibleTrigger({
  ...props
}: React.ComponentProps<typeof CollapsiblePrimitive.Trigger>) {
  return <CollapsiblePrimitive.Trigger data-slot="collapsible-trigger" {...props} />;
}

function CollapsibleContent({
  className,
  ...props
}: React.ComponentProps<typeof CollapsiblePrimitive.Panel>) {
  return (
    <CollapsiblePrimitive.Panel
      data-slot="collapsible-content"
      className={cn(
        "mt-2 data-open:motion-opacity-in-0 data-open:motion-scale-in-[0.98] data-open:motion-translate-y-in-[-4px] data-open:motion-duration-150 data-open:motion-ease-out data-closed:motion-opacity-out-0 data-closed:motion-duration-100",
        className,
      )}
      {...props}
    />
  );
}

function DisclosureChevron() {
  return (
    <svg
      data-slot="disclosure-chevron"
      aria-hidden="true"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.75"
      strokeLinecap="round"
      strokeLinejoin="round"
      className="size-3.5 shrink-0 transition-transform duration-150 ease-out"
    >
      <path d="M4 6l4 4 4-4" />
    </svg>
  );
}

function Disclosure({
  label,
  children,
  open,
  defaultOpen,
  onOpenChange,
  variant = "outline",
  size = "sm",
  className,
  triggerId,
  triggerClassName,
  contentClassName,
  triggerRef,
  triggerAriaLabel,
  triggerTitle,
}: {
  label: React.ReactNode;
  children: React.ReactNode;
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  variant?: VariantProps<typeof buttonVariants>["variant"];
  size?: VariantProps<typeof buttonVariants>["size"];
  className?: string;
  triggerId?: string;
  triggerClassName?: string;
  contentClassName?: string;
  triggerRef?: React.Ref<HTMLButtonElement>;
  triggerAriaLabel?: string;
  triggerTitle?: string;
}) {
  return (
    <Collapsible
      open={open}
      defaultOpen={defaultOpen}
      onOpenChange={onOpenChange}
      className={className}
    >
      <CollapsibleTrigger
        ref={triggerRef}
        id={triggerId}
        type="button"
        data-slot="button"
        data-variant={variant}
        data-size={size}
        aria-label={triggerAriaLabel}
        title={triggerTitle}
        className={cn(
          buttonVariants({ variant, size }),
          "justify-between gap-1.5",
          triggerClassName,
        )}
      >
        {label}
        <DisclosureChevron />
      </CollapsibleTrigger>
      <CollapsibleContent className={contentClassName}>{children}</CollapsibleContent>
    </Collapsible>
  );
}

export { Collapsible, CollapsibleContent, CollapsibleTrigger, Disclosure, DisclosureChevron };
