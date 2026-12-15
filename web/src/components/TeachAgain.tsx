import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Group, Modal, Text } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconRefresh } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../api/client";
import { ModelService, type Model } from "../api/gen/mimir/v1/model_pb";
import { allDatasetQueries, allModelQueries, allTrainingQueries, exampleFiles } from "../api/queries";
import { t } from "../i18n";
import { RenewDialog } from "./NewerFile";

// TeachAgain is the model page's button to teach a model again with newer
// examples. A model taught from an uploaded file asks for the newer file;
// one that reads a database or storage fetches its rows again now. Either
// way the pass carries on from the model and becomes a new version, live
// only if it does at least as well. Models that learn again some other
// way, or not at all, get no button.
export function TeachAgain({ model: m }: { model: Model }) {
  const { data } = useQuery(exampleFiles(m.id));
  const [open, setOpen] = useState(false);
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const teach = useMutation(ModelService.method.teachAgain, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allTrainingQueries });
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      notifications.show({ color: "teal", message: t("It's learning from the newest rows now.") });
      setOpen(false);
      await navigate({ to: "/training/$id", params: { id: res.jobId } });
    },
  });
  if (!data) return null;
  const fetches = !data.renewable && (data.source === "database" || data.source === "storage");
  if (!data.renewable && !fetches) return null;
  const close = () => { teach.reset(); setOpen(false); };

  return (
    <>
      <Button variant="default" leftSection={<IconRefresh size={18} />} onClick={() => setOpen(true)}>{t("Teach again")}</Button>
      {data.renewable && open && <RenewDialog model={m} kind={data.kind} opened={open} onClose={close} />}
      {fetches && (
        <Modal opened={open} onClose={close} title={<Text fw={700} size="lg">{t("Teach {name} again?", { name: m.name })}</Text>} centered radius="lg">
          <Text size="sm" mb="sm">
            {data.source === "database"
              ? t("It runs its database query now and learns from the newest rows, carrying on from the model as it is.")
              : t("It reads its files in storage now and learns from the newest rows, carrying on from the model as it is.")}
          </Text>
          <Text size="sm" c="dimmed" mb="lg">{t("The result is a new version. It goes live only if it does at least as well as the version answering now; otherwise it's kept under Versions for you to choose. Apps keep using the same model.")}</Text>
          {teach.error && <Alert color="red" mb="md" icon={<IconAlertCircle />}>{message(teach.error)}</Alert>}
          <Group justify="flex-end">
            <Button variant="default" onClick={close}>{t("Cancel")}</Button>
            <Button leftSection={<IconRefresh size={18} />} loading={teach.isPending} onClick={() => teach.mutate({ modelId: m.id })}>{t("Teach again")}</Button>
          </Group>
        </Modal>
      )}
    </>
  );
}
