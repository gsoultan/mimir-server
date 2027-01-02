import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Group, Modal, PasswordInput, Select, Stack, Table, Text, TextInput } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconSearch, IconUser } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { z } from "zod";
import { useState } from "react";

import { message } from "../../api/client";
import { Role, UserService, type User } from "../../api/gen/mimir/v1/access_pb";
import { allUserQueries, listModels, listTeams, listUsers, whoAmI } from "../../api/queries";
import { AccessPicker, defaultAccess, describe, fromProto, type AccessValue } from "../../components/AccessPicker";
import { Acts, Entry, Lines, Note, Page, Pane, Pills, Side, Tag, Wide } from "../../components/kit";
import { roles } from "../../lib/roles";
import { ago } from "../../lib/format";
import { t } from "../../i18n";

export const Route = createFileRoute("/_app/users")({
  validateSearch: z.object({ person: z.string().optional(), add: z.boolean().optional() }),
  loader: async ({ context }) => {
    const me = await context.queryClient.ensureQueryData(whoAmI);
    return Promise.all([
      context.queryClient.ensureQueryData(listUsers),
      context.queryClient.ensureQueryData(listModels),
      me.permissions.includes("teams.manage") ? context.queryClient.ensureQueryData(listTeams) : null,
    ]);
  },
  component: Users,
});

function Users() {
  const { data } = useSuspenseQuery(listUsers);
  const { data: models } = useSuspenseQuery(listModels);
  const { data: me } = useSuspenseQuery(whoAmI);
  const { queryClient } = Route.useRouteContext();
  const navigate = useNavigate();
  const search = Route.useSearch();
  const [q, setQ] = useState("");
  const [removing, setRemoving] = useState<User>();
  const names = new Map(models.models.map((m) => [m.id, m.name]));
  const canManageAdmins = me.permissions.includes("users.admin");
  const maxRole = canManageAdmins ? Role.OWNER : Role.EDITOR;
  const manyTeams = me.permissions.includes("teams.manage");
  const refresh = () => queryClient.invalidateQueries({ queryKey: allUserQueries });
  const found = data.users.filter((u) => `${u.name} ${u.email}`.toLowerCase().includes(q.trim().toLowerCase()));
  const open = data.users.find((u) => u.id === search.person) ?? data.users.find((u) => u.id === me.user?.id) ?? data.users[0];
  const adding = search.add === true;
  const go = (p: { person?: string; add?: boolean }) => navigate({ to: "/users", search: p, replace: true });
  const roleName = (r?: Role) => roles.find((x) => x.value === r)?.label ?? t("Unknown");

  const remove = useMutation(UserService.method.deleteUser, {
    onSuccess: async () => { await refresh(); notifications.show({ message: t("{name} was removed.", { name: removing?.name }) }); setRemoving(undefined); go({}); },
  });
  const locked = (u: User) => (u.access?.role ?? 0) >= Role.ADMIN && !canManageAdmins;

  return (
    <Page
      title={t("People")}
      crumbs={[{ label: t("Settings"), to: "/settings" }, { label: t("People") }]}
      intro={manyTeams ? t("Who can sign in, which team they're in, and which models each person can reach.") : t("Who in {n1} can sign in, and which models each person can reach.", { n1: me.user?.teamName ?? t("your team") })}
    >
      <Side min={340}>
        <Pane grow={1} label={t("People")}>
          <TextInput label={t("Find someone")} leftSection={<IconSearch size={16} />} value={q} onChange={(e) => setQ(e.currentTarget.value)} />
          {found.length === 0 ? <Text size="sm" c="dimmed">{t("Nobody here has that in their name or email.")}</Text> : (
            <Lines label={t("People")}>
              {found.map((u) => (
                <Entry key={u.id} on={!adding && u.id === open?.id} onPick={() => go({ person: u.id })} icon={<IconUser size={20} />}
                  title={u.id === me.user?.id ? t("{name} (you)", { name: u.name }) : u.name}
                  text={<><span className="block truncate" title={u.email}>{u.email}</span>{u.lastSignInTime ? t("Last signed in {lastSignInTime}", { lastSignInTime: ago(u.lastSignInTime) }) : t("Never signed in")}</>}
                  right={<Group gap={4} justify="flex-end">{u.disabled ? <Tag tone="look">{t("Disabled")}</Tag> : <Tag>{roleName(u.access?.role)}</Tag>}</Group>} />
              ))}
            </Lines>
          )}
        </Pane>
        <Pane grow={1.2} label={t("This person")}>
          <Pills label={t("This person or someone new")} value={adding ? "add" : "person"} onChange={(v) => go(v === "add" ? { add: true } : { person: open?.id })}
            data={[{ value: "person", label: t("This person") }, { value: "add", label: t("Add someone") }]} />
          {adding ? (
            <PersonForm key="add" maxRole={maxRole} teams={manyTeams} myTeam={me.user?.teamId ?? ""} onDone={refresh} onSaved={() => go({})} />
          ) : open && (
            <>
              <div>
                <div className="flex flex-wrap items-center gap-2"><b className="k-name">{open.name}</b>
                  {open.twoFactor && <Tag tone="good">{t("2-step")}</Tag>}
                  {manyTeams && <Tag>{open.teamName}</Tag>}
                </div>
                <Text size="sm" c="dimmed" className="break-all">{open.email}</Text>
                <Text size="sm" mt={4}>{open.teamId === me.user?.teamId ? describe(open.access, names) : describe(open.access)}</Text>
              </div>
              {locked(open) ? <Note>{t("Only an owner can change an admin or an owner.")}</Note> : (
                <PersonForm key={open.id} user={open} maxRole={maxRole} teams={manyTeams} myTeam={me.user?.teamId ?? ""} onDone={refresh}
                  onRemove={open.id === me.user?.id ? undefined : () => setRemoving(open)} />
              )}
            </>
          )}
        </Pane>
      </Side>
      <Pane title={t("What each one can do")}>
        <Wide label={t("What each one can do")}>
          <Table verticalSpacing={8} fz="sm">
            <Table.Thead><Table.Tr><Table.Th>{t("Role")}</Table.Th><Table.Th>{t("What they can do")}</Table.Th></Table.Tr></Table.Thead>
            <Table.Tbody>{roles.map((r) => <Table.Tr key={r.value}><Table.Td fw={650}>{r.label}</Table.Td><Table.Td>{r.blurb}</Table.Td></Table.Tr>)}</Table.Tbody>
          </Table>
        </Wide>
      </Pane>

      <Modal opened={!!removing} onClose={() => setRemoving(undefined)} title={t("Remove {name}?", { name: removing?.name })} centered>
        <Text mb="lg">{t("They won't be able to sign in, and their API keys stop working.")}</Text>
        {remove.error && <Alert color="red" mb="md" icon={<IconAlertCircle />}>{message(remove.error)}</Alert>}
        <Group justify="flex-end">
          <Button variant="default" onClick={() => setRemoving(undefined)}>{t("Keep them")}</Button>
          <Button color="red" loading={remove.isPending} onClick={() => removing && remove.mutate({ id: removing.id })}>{t("Remove")}</Button>
        </Group>
      </Modal>
    </Page>
  );
}

// PersonForm changes one person, or adds someone new.
function PersonForm({ maxRole, teams, myTeam, user, onDone, onSaved, onRemove }: { maxRole: Role; teams: boolean; myTeam: string; user?: User; onDone: () => Promise<unknown>; onSaved?: () => void; onRemove?: () => void }) {
  const [team, setTeam] = useState(user?.teamId ?? myTeam);
  const [name, setName] = useState(user?.name ?? "");
  const [email, setEmail] = useState(user?.email ?? "");
  const [password, setPassword] = useState("");
  const [disabled, setDisabled] = useState(user?.disabled ?? false);
  const [resetTwoFactor, setResetTwoFactor] = useState(false);
  const [access, setAccess] = useState<AccessValue>(user ? fromProto(user.access) : defaultAccess);
  const finish = async (what: string) => { await onDone(); notifications.show({ color: "teal", message: what }); setPassword(""); setResetTwoFactor(false); onSaved?.(); };
  const create = useMutation(UserService.method.createUser, { onSuccess: () => finish(t("{name} can now sign in.", { name })) });
  const update = useMutation(UserService.method.updateUser, { onSuccess: () => finish(t("Saved.")) });
  const pending = create.isPending || update.isPending;
  const error = create.error ?? update.error;

  // Models listed here are the caller's team's; someone in another team
  // gets all of that team's models, or picks are made from inside it.
  const otherTeam = team !== myTeam;
  const sent = otherTeam ? { ...access, allModels: true, modelIds: [] } : access;
  const moved = !!user && team !== user.teamId;
  function submit() {
    if (user) update.mutate({ id: user.id, name, access: sent, disabled, newPassword: password, resetTwoFactor, teamId: team });
    else create.mutate({ name, email, password, access: sent, teamId: team });
  }

  return (
          <form onSubmit={(e) => { e.preventDefault(); submit(); }}>
        <Stack>
          <TextInput label={t("Name")} required maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
          <TextInput label={t("Email")} type="email" required disabled={!!user} value={email} onChange={(e) => setEmail(e.currentTarget.value)} />
          <PasswordInput
            label={user ? t("New password") : t("First password")}
            description={user ? t("Leave empty to keep their password. Setting one signs them out everywhere and revokes their API keys.") : t("Tell it to them; they can change it after signing in. At least 10 characters.")}
            autoComplete="new-password"
            required={!user}
            minLength={10}
            value={password}
            onChange={(e) => setPassword(e.currentTarget.value)}
          />
          {teams && <TeamSelect value={team} onChange={setTeam} />}
          {moved && <Alert color="yellow">{t("Moving")}{" "}{user?.name}{" "}{t("signs them out everywhere and revokes their API keys, since those were for their old team.")}</Alert>}
          <AccessPicker value={sent} onChange={setAccess} maxRole={maxRole} subject={name.trim() || t("this person")} otherTeam={otherTeam} />
          {user && (
            <Group gap="xs">
              <Button variant={disabled ? "light" : "subtle"} color={disabled ? "teal" : "red"} onClick={() => setDisabled(!disabled)}>
                {disabled ? t("Enable this account") : t("Disable this account")}
              </Button>
              {user.twoFactor && (
                <Button variant={resetTwoFactor ? "light" : "subtle"} color={resetTwoFactor ? "yellow" : "gray"} onClick={() => setResetTwoFactor(!resetTwoFactor)}>
                  {resetTwoFactor ? t("Will reset two-step verification") : t("Reset two-step verification")}
                </Button>
              )}
            </Group>
          )}
          {resetTwoFactor && <Text size="xs" c="dimmed">{t("For when they lost their phone. They'll sign in with their password alone and can set it up again.")}</Text>}
          {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
          <Acts>
            <Button type="submit" loading={pending}>{user ? t("Save") : t("Add person")}</Button>
            {onRemove && <Button color="red" variant="light" onClick={onRemove}>{t("Remove")}</Button>}
          </Acts>
        </Stack>
      </form>
  );
}

function TeamSelect({ value, onChange }: { value: string; onChange: (id: string) => void }) {
  const { data } = useSuspenseQuery(listTeams);
  return (
    <Select
      label={t("Team")}
      description={t("They'll see only this team's models and examples.")}
      data={data.teams.map((t) => ({ value: t.id, label: t.name }))}
      value={value}
      onChange={(v) => v && onChange(v)}
      allowDeselect={false}
    />
  );
}
