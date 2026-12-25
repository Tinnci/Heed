import { cn } from "cn";
import { Collapsible as CollapsiblePrimitive } from "radix-ui";
import type * as React from "react";
import { Button, type buttonVariants } from "./button";
import type { VariantProps } from "class-variance-authority";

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
}: React.ComponentProps<typeof CollapsiblePrimitive.Content>) {
  return (
    <CollapsiblePrimitive.Content
      data-slot="collapsible-content"
      className={cn("mt-2", className)}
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
      className="size-3.5 shrink-0 transition-transform duration-150"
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
      <CollapsibleTrigger asChild>
        <Button
          ref={triggerRef}
          id={triggerId}
          type="button"
          variant={variant}
          size={size}
          aria-label={triggerAriaLabel}
          title={triggerTitle}
          className={cn("justify-between gap-1.5", triggerClassName)}
        >
          {label}
          <DisclosureChevron />
        </Button>
      </CollapsibleTrigger>
      <CollapsibleContent className={contentClassName}>{children}</CollapsibleContent>
    </Collapsible>
  );
}

export { Collapsible, CollapsibleContent, CollapsibleTrigger, Disclosure, DisclosureChevron };
