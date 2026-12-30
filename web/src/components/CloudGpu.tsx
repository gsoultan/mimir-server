import { useMutation } from "@connectrpc/connect-query";
import { Alert, Anchor, Autocomplete, Badge, Button, Card, Code, Collapse, Group, NumberInput, PasswordInput, Select, SimpleGrid, Stack, Switch, Text, TextInput, Title } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Children, useEffect, useState } from "react";

import { message } from "../api/client";
import { WorkerService, type CloudGpu as Gpu, type CloudGpuProvider } from "../api/gen/mimir/v1/worker_pb";
import { allWorkerQueries, cloudGpu } from "../api/queries";
import { ago } from "../lib/format";
import { t } from "../i18n";

// HELP says, for each provider, where its credentials come from and what
// its prices mean. The GPUs and prices themselves come from the server.
const HELP: Record<string, { site: string; keys: React.ReactNode; prices: string }> = {
  modal: {
    site: "https://modal.com",
    keys: <>{t("From Settings → API tokens on modal.com. Leave both empty to use")}{" "}<Code>MODAL_TOKEN_ID</Code>{" "}{t("and")}{" "}<Code>MODAL_TOKEN_SECRET</Code>{" "}{t("from the console's environment.")}</>,
    prices: t("Prices are Modal's, per hour the machine runs; its CPU and memory add about $0.24."),
  },
  aws: {
    site: "https://aws.amazon.com/ec2/",
    keys: <>{t("An access key of an IAM user allowed to run, describe and terminate EC2 instances. Leave both empty to use the console's own AWS credentials. A new account must first ask AWS to raise its quota for G instances.")}</>,
    prices: t("On-demand prices in us-east-1, per hour; other regions differ a little, and the 100 GB disk adds about a cent."),
  },
  gcp: {
    site: "https://cloud.google.com/compute",
    keys: <>{t("Paste the JSON key of a service account with the Compute Instance Admin role, from IAM → Service accounts. The machine starts in that account's project, in a zone that has the GPU.")}</>,
    prices: t("On-demand prices in us-central1, per hour, with the machine around the GPU."),
  },
  runpod: {
    site: "https://www.runpod.io",
    keys: <>{t("From Settings → API Keys on runpod.io.")}</>,
    prices: t("RunPod's Secure Cloud prices, per hour the pod runs."),
  },
  lambda: {
    site: "https://lambda.ai",
    keys: <>{t("From API keys in the Lambda Cloud dashboard. Lambda puts an SSH key on every machine; name one you added there. The console never uses it.")}</>,
    prices: t("Lambda's prices, per hour the machine runs. Lambda often runs out of a GPU in a region; try another then."),
  },
  vast: {
    site: "https://vast.ai",
    keys: <>{t("From Account → Keys on vast.ai. It rents the cheapest verified machine with that GPU when one is needed.")}</>,
    prices: t("Vast.ai is a market: each start takes the cheapest offer at the time, usually near these prices."),
  },
};

const STATES: Record<string, { label: string; color: string }> = {
  off: { label: t("Off"), color: "gray" },
  asleep: { label: t("Asleep"), color: "gray" },
  starting: { label: t("Starting"), color: "blue" },
  running: { label: t("Running"), color: "teal" },
  failed: { label: t("Didn't start"), color: "red" },
};

type Form = { enabled: boolean; provider: string; tokenId: string; tokenSecret: string; gpu: string; region: string; sshKey: string; consoleUrl: string; idleMinutes: number; maxHours: number; capacity: number; machines: number; programUrl: string };

const formOf = (g: Gpu | undefined): Form => ({
  enabled: g?.enabled ?? false,
  provider: g?.provider || "modal",
  tokenId: g?.tokenId ?? "",
  tokenSecret: "",
  gpu: g?.gpu || "L4",
  region: g?.region ?? "",
  sshKey: g?.sshKey ?? "",
  consoleUrl: g?.consoleUrl || location.origin,
  idleMinutes: g?.idleMinutes || 5,
  maxHours: g?.maxHours || 6,
  capacity: g?.capacity || 1,
  machines: g?.machines || 1,
  programUrl: g?.programUrl ?? "",
});

// Hint explains the row of fields above it, so fields side by side stay
// the same height.
function Hint({ children }: { children: React.ReactNode }) {
  return <Text size="xs" c="dimmed" mt={-4}>{children}</Text>;
}

const SECRET_LABEL: Record<string, string> = {
  modal: t("Token secret"),
  aws: t("Secret access key"),
  gcp: t("Service account key (JSON)"),
};

// Fields lays fields out two to a row; an odd one out at the end takes the
// whole row, so the form stays even whichever provider asks for what.
function Fields({ children }: { children: React.ReactNode }) {
  const items = Children.toArray(children).filter(Boolean);
  return (
    <SimpleGrid cols={{ base: 1, sm: 2 }} spacing="md" verticalSpacing="sm">
      {items.map((c, i) => (items.length % 2 === 1 && i === items.length - 1 ? <div key={i} style={{ gridColumn: "1 / -1" }}>{c}</div> : c))}
    </SimpleGrid>
  );
}

// CloudGpu sets up renting a GPU for training: the console starts one on
// the chosen provider when a run waits that learns on a GPU and that
// nothing else takes, and it stops once it has had nothing to do for a few
// minutes. Which types learn on one is the server's to say (learns_on_gpu
// in mimir-arch); the text here says it in words.
export function CloudGpu() {
  const { data } = useSuspenseQuery({ ...cloudGpu, refetchInterval: 5000 });
  const g = data.cloudGpu;
  const providers = data.providers;
  const queryClient = useQueryClient();
  const [form, setForm] = useState<Form>(() => formOf(g));
  const [advanced, setAdvanced] = useState(!!g?.programUrl || (g ? !g.canServeProgram : false));
  const saved = g?.workerId ?? "";
  // Start over from what is stored when it changes elsewhere.
  useEffect(() => setForm(formOf(g)), [saved]);
  const set = (p: Partial<Form>) => setForm((f) => ({ ...f, ...p }));
  const provider: CloudGpuProvider | undefined = providers.find((p) => p.id === form.provider);
  const name = provider?.name ?? t("the provider");
  const savedName = providers.find((p) => p.id === g?.provider)?.name ?? t("the provider");
  const help = HELP[form.provider] ?? HELP.modal!;
  // A secret stored for this provider is kept when the field is empty.
  const hasSecret = !!g?.hasTokenSecret && g.provider === form.provider;
  const pick = (id: string | null) => {
    const p = providers.find((x) => x.id === id);
    if (!p) return;
    const same = p.id === g?.provider;
    set({ provider: p.id, gpu: same ? g!.gpu : p.defaultGpu, region: same ? g!.region : p.defaultRegion, tokenId: same ? g!.tokenId : "", tokenSecret: "" });
  };
  const save = useMutation(WorkerService.method.updateCloudGpu, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allWorkerQueries });
      setForm(formOf(res.cloudGpu));
      const on = providers.find((p) => p.id === res.cloudGpu?.provider);
      notifications.show({ color: "teal", message: res.cloudGpu?.enabled ? t("Runs that learn on a GPU will start a {n1} on {name} when they wait.", { n1: on?.gpus.find((x) => x.id === res.cloudGpu?.gpu)?.label.split(" ·")[0] ?? res.cloudGpu.gpu, name: on?.name }) : t("Renting a GPU is off.") });
    },
  });
  const stop = useMutation(WorkerService.method.stopCloudGpu, {
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: allWorkerQueries });
      notifications.show({ color: "teal", message: t("The GPU on {savedName} is stopped. Runs on it went back in the queue.", { savedName }) });
    },
  });
  const st = STATES[g?.state ?? "off"] ?? { label: t("Off"), color: "gray" };
  // One the console couldn't stop may run whatever the state says.
  const live = g?.state === "starting" || g?.state === "running" || !!g?.stuck;

  return (
    <Card withBorder radius="lg" padding="lg" className="max-w-2xl">
      <Group justify="space-between" align="flex-start" mb={4}>
        <Title order={3} fz="md">{t("Rent a GPU for training")}</Title>
        <Badge variant="light" color={st.color}>{st.label}</Badge>
      </Group>
      <Stack gap="sm">
        <Text size="sm" c="dimmed">{t("When a training run that learns on a GPU waits and nothing here takes it, the console starts a machine with one on")}{" "}<Anchor href={help.site} target="_blank" rel="noreferrer">{name}</Anchor>{t(", trains there, and removes it once it has had nothing to do for a few minutes, so you pay only while it trains. The models it trains are answered by your other workers, which get the new weights with the next question.")}</Text>
        <Text size="sm" c="dimmed">{t("Boosted trees and fine-tunes of language models learn on a GPU. So do the types built on boosted trees, such as rankings, ratings, counts and time until something happens. Networks for photos, sounds and text, like every other type, learn on the processor for now. No GPU is rented for those: they train on your workers or on this console.")}</Text>
        {g?.state === "asleep" && <Text size="sm">{t("Nothing is waiting for it. It starts when a run that learns on a GPU waits.")}</Text>}
        {g?.state === "starting" && <Text size="sm">{t("Starting on")}{" "}{savedName}{g.stateTime ? `, ${ago(g.stateTime)}` : ""}{t(". A machine takes from one to a few minutes to boot and join.")}</Text>}
        {g?.state === "running" && (g.running > 1
          ? <Text size="sm">{t("{n} machines are running and training. They show as Rented GPU, Rented GPU 2 and so on under Workers above.", { n: g.running })}</Text>
          : <Text size="sm">{t("Running and training. It shows as")}{" "}<b>{t("Rented GPU")}</b>{" "}{t("under Workers above.")}</Text>)}
        {g?.state === "failed" && <Alert color="red" icon={<IconAlertCircle />}>{g.error}</Alert>}
        {g?.stuck && (
          <Alert color="red" icon={<IconAlertCircle />} title={t("A rented machine may still be running")}>
            <Text size="sm">{t("The console can't stop a machine it rented, so you may still be paying for it. It keeps trying. To be sure, stop the machine yourself on the provider's site, and check that the key saved here still works.")}</Text>
            <Text size="sm" mt={4}>{g.stuck}</Text>
          </Alert>
        )}
        {live && (
          <Group>
            <Button variant="default" color="red" size="xs" loading={stop.isPending} onClick={() => stop.mutate({})}>{t("Stop it now")}</Button>
            {stop.error && <Text size="sm" c="red">{message(stop.error)}</Text>}
          </Group>
        )}

        <Switch label={t("Start a GPU when a training run waits")} checked={form.enabled} onChange={(e) => set({ enabled: e.currentTarget.checked })} />
        <Collapse expanded={form.enabled}>
          <Stack gap="sm">
            <SimpleGrid cols={{ base: 1, sm: 2 }} spacing="md" verticalSpacing="sm">
              <Select label={t("Rent from")} data={providers.map((p) => ({ value: p.id, label: p.name }))} value={form.provider} onChange={pick} allowDeselect={false} />
              <Select label="GPU" data={(provider?.gpus ?? []).map((x) => ({ value: x.id, label: x.label }))} value={form.gpu} onChange={(v) => v && set({ gpu: v })} allowDeselect={false} />
            </SimpleGrid>
            <Hint>{help.prices}{" "}{t("A T4, L4 or A10 suits boosted trees and small language models; a big language model needs one with more memory. Trees grow on the GPU when a table has more than about 16,000 rows to learn from and no category column, such as a city. Other tables learn on the machine's processor.")}</Hint>
            <Fields>
              {(form.provider === "modal" || form.provider === "aws") && (
                <TextInput label={form.provider === "aws" ? t("Access key id") : t("Modal token id")} placeholder={form.provider === "aws" ? "AKIA…" : "ak-…"} value={form.tokenId} onChange={(e) => set({ tokenId: e.currentTarget.value })} />
              )}
              <PasswordInput label={SECRET_LABEL[form.provider] ?? t("API key")} placeholder={hasSecret ? t("Saved; leave empty to keep") : form.provider === "modal" ? "as-…" : form.provider === "gcp" ? t("{ \"type\": \"service_account\", … }") : ""} value={form.tokenSecret} onChange={(e) => set({ tokenSecret: e.currentTarget.value })} />
              {form.provider === "lambda" && <TextInput label={t("SSH key name")} placeholder={t("As named in Lambda Cloud")} value={form.sshKey} onChange={(e) => set({ sshKey: e.currentTarget.value })} />}
              {(provider?.regions.length ?? 0) > 0 && (
                <Autocomplete label={form.provider === "gcp" ? t("Zone") : t("Region")} data={provider!.regions} value={form.region} onChange={(v) => set({ region: v })} />
              )}
              <TextInput label={t("This console's address")} placeholder="https://mimir.example.com" value={form.consoleUrl} onChange={(e) => set({ consoleUrl: e.currentTarget.value })} />
            </Fields>
            <Hint>{help.keys}{" "}{t("Secrets are stored encrypted and never shown again. The address is where the GPU machine reaches this console over https, from the internet.")}</Hint>
            <SimpleGrid cols={{ base: 1, sm: 3 }} spacing="md" verticalSpacing="sm">
              <NumberInput label={t("Stop after idle")} suffix=" min" min={1} max={120} value={form.idleMinutes} onChange={(v) => set({ idleMinutes: Number(v) || 5 })} />
              <NumberInput label={t("Longest per machine")} suffix=" h" min={1} max={24} value={form.maxHours} onChange={(v) => set({ maxHours: Number(v) || 6 })} />
              <NumberInput label={t("Runs at once")} min={1} max={16} value={form.capacity} onChange={(v) => set({ capacity: Number(v) || 1 })} />
            </SimpleGrid>
            <Hint>{t("It waits this long for more runs before stopping. Allow more hours than your longest run takes: a run still going when its machine reaches the limit fails, as another machine would have to start it from nothing. Runs at once share the one GPU.")}</Hint>
            <Select label={t("Machines at once")} className="max-w-xs" allowDeselect={false} value={String(form.machines)} onChange={(v) => set({ machines: Number(v) || 1 })}
              data={Array.from({ length: 16 }, (_, i) => i + 1).map((k) => ({ value: String(k), label: k === 1 ? t("One machine") : t("Up to {k} machines", { k }) }))} />
            <Hint>{t("A run on Automatic starts the first machine, Rented GPU. The others, Rented GPU 2 and so on, start for the runs you place on them under Train on, so that several learn at the same time. Each machine is billed while it runs.")}</Hint>
            <Anchor component="button" type="button" size="sm" style={{ alignSelf: "flex-start" }} onClick={() => setAdvanced((a) => !a)}>{advanced ? t("Hide") : t("Where the GPU gets mimir-server")}</Anchor>
            <Collapse expanded={advanced}>
              <TextInput label={t("Download address")} placeholder="https://…/mimir-server" value={form.programUrl} onChange={(e) => set({ programUrl: e.currentTarget.value })}
                description={g?.canServeProgram
                  ? t("Empty: the machine downloads this console's own program from it, so both run the same version. Or give an https address of mimir-server for linux/amd64.")
                  : t("This console has no program for the machine: it doesn't run on linux/amd64, or it is the static build, which can't use a GPU. Give an https address of the ordinary build of mimir-server for linux/amd64, the same version as the console.")} />
            </Collapse>
          </Stack>
        </Collapse>
        {save.error && <Alert color="red" icon={<IconAlertCircle />}>{message(save.error)}</Alert>}
        <Group justify="flex-end">
          <Button loading={save.isPending} disabled={!form.enabled && !g?.enabled} onClick={() => save.mutate(form)}>{t("Save")}</Button>
        </Group>
        <Text size="xs" c="dimmed">{t("A run on Automatic goes to a rented GPU only when nothing else takes it. While \"Training on this console\" is on, the console takes it, so pick Rented GPU under \"Train on\" for a run you want there. With it off, runs that don't learn on a GPU wait for a worker of your own.")}</Text>
      </Stack>
    </Card>
  );
}
