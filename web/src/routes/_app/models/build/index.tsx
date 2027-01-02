import { IconCode, IconDatabase, IconFileUpload, IconHelp, IconLayoutGrid, IconPhoto, IconTable, IconTextSize } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";

import { listDatasets } from "../../../../api/queries";
import { EightSteps } from "../../../../components/EightSteps";
import { GoCard, GoLine, Grid, Page, Pane } from "../../../../components/kit";
import { t } from "../../../../i18n";

export const Route = createFileRoute("/_app/models/build/")({ component: NewModel });

// NewModel is where every model starts: what people have decides the way.
// What they want to know is asked there, once the data is in.
function NewModel() {
  const { data } = useQuery(listDatasets);
  const saved = data?.datasets.length ?? 0;
  return (
    <Page title={t("New model")} intro={t("A model learns from your examples. Then it can answer for new ones.")}>
      <Pane title={t("What do you have?")}>
        <Grid min={215}>
          <GoCard soft to={{ to: "/models/build/data" }} icon={<IconDatabase />} title={t("Your data")} text={t("Databases, CSV, Excel, online files and other apps. Mix them as you like.")} />
          <GoCard soft to={{ to: "/models/teach", search: { data: "photos" } }} icon={<IconPhoto />} title={t("Photos or sounds")} text={t("In folders, one folder for each answer. Or mark what is in each photo.")} />
          <GoCard soft to={{ to: "/models/finetune" }} icon={<IconTextSize />} title={t("Text")} text={t("Questions with answers, messages, or your own writing.")} />
          <GoCard soft to={{ to: "/templates" }} icon={<IconLayoutGrid />} title={t("Nothing yet")} text={t("Look around with ready examples. You can't break anything.")} />
        </Grid>
      </Pane>
      <Pane title={t("What happens then")} intro={t("8 small steps, one at a time. mimir fills in the choices, and you can stop and go on later.")}>
        <EightSteps />
      </Pane>
      <Pane title={t("Something else?")}>
        <Grid min={320} gap={10}>
          <GoLine icon={<IconHelp />} title={t("I don't know what I need")} text={t("See what mimir can answer, with examples")} to={{ to: "/models/build/$goal", params: { goal: "yes_no" } }} />
          <GoLine icon={<IconTable />} title={t("I want to use data that is in mimir")} text={saved ? (saved === 1 ? t("1 table, set of photos or text is here") : t("{n} tables, sets of photos and texts are here", { n: saved })) : t("The same rows or photos as another model")} to={{ to: "/datasets" }} />
          <GoLine icon={<IconFileUpload />} title={t("I have a model file")} text={t("A Mimir Model, ONNX or GGUF, or from Hugging Face")} to={{ to: "/models/new" }} />
          <GoLine icon={<IconCode />} title={t("I want to write the model myself")} text={t("Your own model in Rust, for developers")} to={{ to: "/models/build/code" }} />
        </Grid>
      </Pane>
    </Page>
  );
}
