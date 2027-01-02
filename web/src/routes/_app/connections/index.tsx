import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";

import { getConnection, listConnections } from "../../../api/queries";
import { ConnectionDetail, ConnectionList, ConnectionsFrame, NoConnections } from "../../../components/data/ConnectionsFrame";
import { Side } from "../../../components/kit";

export const Route = createFileRoute("/_app/connections/")({
  loader: ({ context }) => context.queryClient.ensureQueryData(listConnections),
  component: Connections,
});

// Connections lists what you have, with the first one open on the right.
function Connections() {
  const { data } = useSuspenseQuery(listConnections);
  const first = data.connections[0];
  const { data: open } = useQuery({ ...getConnection(first?.id ?? ""), enabled: !!first });
  return (
    <ConnectionsFrame now="yours">
      {!first ? <NoConnections /> : (
        <Side min={380}>
          <ConnectionList connections={data.connections} open={first.id} />
          {open ? <ConnectionDetail data={open} /> : <div />}
        </Side>
      )}
    </ConnectionsFrame>
  );
}
