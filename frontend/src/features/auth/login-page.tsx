import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import { loginMutation, meQueryKey } from "@/api/gen/@tanstack/react-query.gen"
import { Logo } from "@/components/app-shell"
import { PageTitle } from "@/components/page-title"
import { Alert, AlertDescription } from "@/components/ui/alert"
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
import { Spinner } from "@/components/ui/spinner"

// NFR-002: password + TOTP.
export function LoginPage({ redirectTo }: { redirectTo?: string }) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const [code, setCode] = React.useState("")
  const login = useMutation({
    ...loginMutation(),
    onSuccess: (me) => {
      queryClient.setQueryData(meQueryKey(), me)
      void navigate({ to: redirectTo ?? "/" })
    },
  })

  function onSubmit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const form = new FormData(event.currentTarget)
    login.mutate({
      body: {
        username: String(form.get("username") ?? ""),
        password: String(form.get("password") ?? ""),
        totp: code,
      },
    })
  }

  return (
    <div className="flex min-h-svh items-center justify-center bg-background px-4 py-10">
      <PageTitle />
      <form
        onSubmit={onSubmit}
        className="flex w-full max-w-[380px] flex-col gap-6 rounded-xl border bg-card px-8 py-9"
      >
        <div className="flex items-center gap-2.5">
          <Logo className="size-12" />
          <span className="text-lg font-semibold">Heimdall</span>
        </div>
        <h1 className="text-xl font-semibold">Sign in</h1>
        {login.isError ? (
          <Alert variant="destructive">
            <AlertDescription>{errorMessage(login.error)}</AlertDescription>
          </Alert>
        ) : null}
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
                    className="size-11 text-lg"
                  />
                ))}
              </InputOTPGroup>
            </InputOTP>
            <FieldDescription>
              From the authenticator app you set up for this instance.
            </FieldDescription>
          </Field>
        </FieldGroup>
        <Button
          type="submit"
          size="lg"
          className="h-11"
          disabled={login.isPending || code.length < 6}
        >
          {login.isPending ? <Spinner /> : null}
          Sign in
        </Button>
      </form>
    </div>
  )
}
