import AdminDashboard from "#components/admin/Dashboard";
import AdminLayout from "#components/admin/Layout";
import AdminSalesMonitoring from "#components/admin/SalesMonitoring";
import AdminSettings from "#components/admin/Settings";
import AdminUsers from "#components/admin/Users";
import AdminVendos from "#components/admin/Vendos";
import AdminVouchRates from "#components/admin/VouchRates";
import { Route, Switch } from "wouter";

export function Admin() {
    return (
        <AdminLayout>
            <Switch>
                <Route path="/"><AdminDashboard /></Route>
                <Route path="/dashboard"><AdminDashboard /></Route>
                <Route path="/sales"><AdminSalesMonitoring /></Route>
                <Route path="/users"><AdminUsers /></Route>
                <Route path="/vendos"><AdminVendos /></Route>
                <Route path="/vouch_rates"><AdminVouchRates /></Route>
                <Route path="/settings"><AdminSettings /></Route>
            </Switch>
        </AdminLayout>
    );
}

export default Admin;
