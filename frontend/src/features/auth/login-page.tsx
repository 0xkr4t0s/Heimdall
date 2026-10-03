import * as React from "react"
import { useNavigate } from "@tanstack/react-router"

import { Logo } from "@/components/app-shell"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldDescription,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import {
  InputOTP,
  InputOTPGroup,
  InputOTPSlot,
} from "@/components/ui/input-otp"

// NFR-002: password + TOTP. Submission is wired to the auth API in M0.7; until then it only navigates.
export function LoginPage() {
  const navigate = useNavigate()
  const [code, setCode] = React.useState("")

  function onSubmit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault()
    void navigate({ to: "/cases" })
  }

  return (
    <div className="flex min-h-svh items-center justify-center bg-background px-4 py-10">
      <form
        onSubmit={onSubmit}
        className="flex w-full max-w-[380px] flex-col gap-6 rounded-xl border bg-card px-8 py-9"
      >
        <div className="flex items-center gap-2.5">
          <Logo />
          <span className="text-[17px] font-semibold">Heimdall</span>
        </div>
        <h1 className="text-[1.375rem] font-semibold">Sign in</h1>
        <FieldGroup>
          <Field>
            <FieldLabel htmlFor="username">Username</FieldLabel>
            <Input
              id="username"
              name="username"
              autoComplete="username"
              required
              className="h-11"
            />
          </Field>
          <Field>
            <FieldLabel htmlFor="password">Password</FieldLabel>
            <Input
              id="password"
              name="password"
              type="password"
              autoComplete="current-password"
              required
              className="h-11"
            />
          </Field>
          <Field>
            <FieldLabel htmlFor="totp">Authenticator code</FieldLabel>
            <InputOTP
              id="totp"
              maxLength={6}
              value={code}
              onChange={setCode}
              autoComplete="one-time-code"
            >
              <InputOTPGroup>
                {Array.from({ length: 6 }, (_, index) => (
                  <InputOTPSlot
                    key={index}
                    index={index}
                    className="size-11 text-base"
                  />
                ))}
              </InputOTPGroup>
            </InputOTP>
            <FieldDescription>
              From the authenticator app you set up for this instance.
            </FieldDescription>
          </Field>
        </FieldGroup>
        <Button type="submit" size="lg" className="h-11">
          Sign in
        </Button>
      </form>
    </div>
  )
}
