import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";

import { getConnection, listConnections } from "../../../api/queries";
import { ConnectionDetail, ConnectionList, ConnectionsFrame } from "../../../components/data/ConnectionsFrame";
import { Side } from "../../../components/kit";

export const Route = createFileRoute("/_app/connections/$id")({
  loader: ({ context, params }) => Promise.all([
    context.queryClient.ensureQueryData(getConnection(params.id)),
    context.queryClient.ensureQueryData(listConnections),
  ]),
  component: ConnectionPage,
});

// ConnectionPage is the Connections page with this one open on the right.
function ConnectionPage() {
  const { id } = Route.useParams();
  const { data } = useSuspenseQuery(getConnection(id));
  const { data: all } = useSuspenseQuery(listConnections);
  return (
    <ConnectionsFrame now="yours">
      <Side min={340}>
        <ConnectionList connections={all.connections} open={id} />
        <ConnectionDetail data={data} />
      </Side>
    </ConnectionsFrame>
  );
}
