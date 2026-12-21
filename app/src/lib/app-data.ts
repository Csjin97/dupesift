
import type { DataSource } from "./data/datasource";
import { RpcDataSource } from "./data/rpc-datasource";

export const dataSource: DataSource = new RpcDataSource();
